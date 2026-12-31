// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Pure application state and its transitions. Nothing here touches iced or the backend:
//! methods mutate the model and return [`Effect`]s that the app turns into backend calls.

use crate::refresh::Refresh;
use crate::status::StatusEmoji;
use harmony_e2ee::B64;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::backend::LOCAL_ID;
use crate::backend::{
    AroundPage, Attachment, BackendError, Category, CategoryId, Channel, ChannelId, Community,
    CommunityDetail, CommunityId, Delivery, DeviceMark, DmChannel, Event, HostMode, Member,
    Message, MessageId, MessagePage, Millis, ModPerms, OutgoingMessage, Presence, Reaction,
    ReadReceipt, ReceiptSettings, ReplyRef, Role, RoleId, User, UserId, is_placeholder,
};
use crate::backend::{
    BotCommandInfo, CommandUseInfo, CustomEmoji, EmojiGroup, Expression, Picture, Pin, Sticker,
};
use crate::expressions::EmojiRef;
use crate::rail::Rail;
use crate::receipts::{Reader, Receipts};
use crate::richtext::{self, Mentionable};

/// Messages from the same author closer together than this share a header.
/// Most rows of the `:name` emoji suggestions.
pub const EMOJI_SUGGESTIONS: usize = 8;

pub const GROUP_WINDOW_MS: Millis = 7 * 60_000;
/// How long a "typing" notice stays visible without a refresh (valid 8 s, chat spec §2.10).
pub const TYPING_TTL_MS: Millis = 8_000;
/// Minimum gap between our own typing notices. The host allows one per 5 s per channel (chat spec
/// §7); the extra half second keeps network jitter from tripping that limit.
pub const TYPING_SEND_INTERVAL_MS: Millis = 5_500;
const DAY_MS: Millis = 86_400_000;

// ---- dates ----

/// Days since the Unix epoch for a timestamp, in the local day given by `offset_min`.
pub fn day_number(ts: Millis, offset_min: i32) -> i64 {
    (ts + Millis::from(offset_min) * 60_000).div_euclid(DAY_MS)
}

/// Gregorian (year, month, day) for a day number since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

pub(crate) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub fn format_day(day: i64, today: i64) -> String {
    match today - day {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => {
            let (y, m, d) = civil_from_days(day);
            format!("{d} {} {y}", MONTHS[(m - 1) as usize])
        }
    }
}

/// The time of day as the system writes it: with AM and PM, or in 24 hours.
pub fn format_time(ts: Millis, offset_min: i32) -> String {
    static TWELVE: LazyLock<bool> = LazyLock::new(|| {
        // Tests read the same everywhere.
        !cfg!(test)
            && twelve_hour_locale(
                ["LC_ALL", "LC_TIME", "LANG"]
                    .map(|k| std::env::var(k).ok())
                    .each_ref()
                    .map(Option::as_deref),
            )
    });
    let ms = (ts + Millis::from(offset_min) * 60_000).rem_euclid(DAY_MS);
    clock(ms, *TWELVE)
}

/// Whether the locale in force writes a 12-hour clock: the first set of `LC_ALL`, `LC_TIME` and
/// `LANG`. The list is the places that do so by custom; unknown is 24 hours.
pub fn twelve_hour_locale(vars: [Option<&str>; 3]) -> bool {
    const TWELVE: [&str; 16] = [
        "en_US", "en_CA", "en_AU", "en_NZ", "en_IN", "en_PH", "en_PK", "es_US", "es_MX", "es_CO",
        "hi_IN", "bn_BD", "ur_PK", "ko_KR", "zh_TW", "el_GR",
    ];
    let Some(locale) = vars.into_iter().flatten().find(|v| !v.is_empty()) else {
        return false;
    };
    let name = locale.split(['.', '@']).next().unwrap_or_default();
    name.starts_with("ar_") || TWELVE.contains(&name)
}

/// `ms` after midnight as `09:10`, or as `9:10 AM`.
pub fn clock(ms: Millis, twelve: bool) -> String {
    let (hour, minute) = (ms / 3_600_000, ms / 60_000 % 60);
    if !twelve {
        return format!("{hour:02}:{minute:02}");
    }
    let half = if hour < 12 { "AM" } else { "PM" };
    format!("{}:{minute:02} {half}", (hour + 11) % 12 + 1)
}

/// "5 minutes ago" style label.
pub fn format_ago(now: Millis, then: Millis) -> String {
    let secs = ((now - then) / 1000).max(0);
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        0..=44 => "just now".to_owned(),
        45..=3_599 => plural((secs + 30) / 60, "minute"),
        3_600..=86_399 => plural(secs / 3_600, "hour"),
        _ => plural(secs / 86_400, "day"),
    }
}

// ---- timeline ----

/// A row of the rendered timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Day(i64),
    Message {
        index: usize,
        header: bool,
    },
    /// The line of an ended call (index into the call lines given to [`group_timeline`]).
    Call {
        index: usize,
    },
    /// Hidden messages of blocked people, `count` in a row from the message `first`.
    Blocked {
        first: usize,
        count: usize,
    },
}

/// Inserts day separators and decides which messages start a new author group.
#[cfg(test)]
pub fn group_messages(messages: &[Message], offset_min: i32) -> Vec<Item> {
    group_timeline(messages, &[], offset_min)
}

/// Like [`group_messages`], with the lines of ended calls (oldest first) in time order among the
/// messages. A message after a call line starts a new author group.
#[cfg(test)]
pub fn group_timeline(
    messages: &[Message],
    calls: &[crate::calls::CallLine],
    offset_min: i32,
) -> Vec<Item> {
    group_timeline_in(messages, calls, offset_min, false, false, &|_| false)
}

/// [`group_timeline`] for a window of the history: with older (newer) messages not loaded, the
/// call lines before the first (after the last) loaded message are left out; they come with the
/// page that loads that part. Messages that are `hidden` become [`Item::Blocked`] lines.
pub fn group_timeline_in(
    messages: &[Message],
    calls: &[crate::calls::CallLine],
    offset_min: i32,
    has_older: bool,
    has_newer: bool,
    hidden: &dyn Fn(&Message) -> bool,
) -> Vec<Item> {
    let first = messages.first().filter(|_| has_older);
    let last = messages.last().filter(|_| has_newer);
    let from = first.map_or(0, |m| calls.partition_point(|c| c.timestamp < m.timestamp));
    let to = last.map_or(calls.len(), |m| {
        calls.partition_point(|c| c.timestamp <= m.timestamp)
    });
    let mut items = Vec::with_capacity(messages.len() + calls.len() + 4);
    let mut prev: Option<(&Message, i64)> = None;
    let mut last_day: Option<i64> = None;
    let mut after_call = false;
    let mut next_call = from;
    let mut push_calls_before = |ts: i64, items: &mut Vec<Item>, last_day: &mut Option<i64>| {
        let mut any = false;
        while next_call < to && calls[next_call].timestamp < ts {
            let day = day_number(calls[next_call].timestamp, offset_min);
            if *last_day != Some(day) {
                items.push(Item::Day(day));
                *last_day = Some(day);
            }
            items.push(Item::Call { index: next_call });
            next_call += 1;
            any = true;
        }
        any
    };
    for (index, m) in messages.iter().enumerate() {
        if push_calls_before(m.timestamp, &mut items, &mut last_day) {
            after_call = true;
        }
        let day = day_number(m.timestamp, offset_min);
        let new_day = last_day != Some(day);
        if new_day {
            items.push(Item::Day(day));
            last_day = Some(day);
        }
        if hidden(m) {
            match items.last_mut() {
                Some(Item::Blocked { count, .. }) => *count += 1,
                _ => items.push(Item::Blocked {
                    first: index,
                    count: 1,
                }),
            }
            // What follows starts a new author group.
            prev = None;
            after_call = false;
            continue;
        }
        let header = new_day
            || after_call
            || m.reply_to.is_some()
            || prev.is_none_or(|(p, _)| {
                p.author != m.author || m.timestamp - p.timestamp >= GROUP_WINDOW_MS
            });
        items.push(Item::Message { index, header });
        prev = Some((m, day));
        after_call = false;
    }
    push_calls_before(i64::MAX, &mut items, &mut last_day);
    items
}

#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Timeline {
    /// Oldest first.
    pub messages: Vec<Message>,
    pub has_more: bool,
    pub loading_older: bool,
    pub loaded: bool,
    /// Newer messages exist than the last one shown: the window came from a jump to a message.
    pub has_newer: bool,
    /// The message a jump landed on, and when its highlight ends.
    pub highlight: Option<(MessageId, Millis)>,
    /// It is being listed again after a break.
    pub refresh: Option<Refresh>,
    /// The older page under way was asked for before a gap: it no longer fits.
    drop_older: bool,
}

/// How long a message stays highlighted after a jump to it.
pub const HIGHLIGHT_MS: Millis = 3_000;

/// A new id for a message that waits to be sent ([`LOCAL_ID`]).
pub(crate) fn local_id() -> MessageId {
    use std::hash::BuildHasher;
    let mut name = [0; 16];
    for half in name.chunks_mut(8) {
        // Every `RandomState` has keys of its own, seeded by the system.
        let random = std::collections::hash_map::RandomState::new().hash_one(0_u8);
        half.copy_from_slice(&random.to_le_bytes());
    }
    MessageId::new(format!("{LOCAL_ID}{}", B64::encode(&name)))
}

/// What a jump to a message needs.
#[derive(Debug, Clone, PartialEq)]
pub enum Jump {
    /// Already loaded, and highlighted: scroll to it.
    Show,
    /// Load the page around it first.
    Load,
}

impl Timeline {
    pub fn apply_initial(&mut self, page: MessagePage) {
        // Keep anything that arrived (or is pending) while the page was loading.
        let extra: Vec<Message> = std::mem::take(&mut self.messages)
            .into_iter()
            .filter(|m| !page.messages.iter().any(|p| p.id == m.id))
            .collect();
        self.messages = page.messages;
        self.messages.extend(extra);
        self.has_more = page.has_more;
        self.loaded = true;
    }

    /// Merges the newest page of a channel that was listed again (after a reconnect, say):
    /// see [`Refresh::merge`].
    pub fn merge_recent(&mut self, page: MessagePage) {
        let refresh = self
            .refresh
            .clone()
            .unwrap_or_else(|| Refresh::of(&self.messages));
        let gap = refresh.is_gap(&page);
        // A window of older history is left alone: joining the newest page would hide what
        // lies between them.
        if gap && self.has_newer {
            return;
        }
        if gap {
            self.drop_older = self.loading_older;
        }
        // A conversation with nothing from the host has nothing older that is known either.
        if gap || !page.has_more || refresh.knew_nothing() {
            self.has_more = page.has_more;
        }
        self.has_newer = false;
        self.messages = refresh.merge(std::mem::take(&mut self.messages), page);
        self.loaded = true;
    }

    /// Holds a message that did not go out yet.
    fn has_unsent(&self) -> bool {
        self.messages
            .iter()
            .any(|m| matches!(m.delivery, Delivery::Sending | Delivery::Failed(_)))
    }

    /// Forgets what is loaded, so that it loads afresh when it is looked at. What was not
    /// sent stays.
    fn unload(&mut self) {
        self.messages
            .retain(|m| matches!(m.delivery, Delivery::Sending | Delivery::Failed(_)));
        self.loaded = false;
        self.has_newer = false;
        self.refresh = None;
        self.drop_older = self.loading_older;
    }

    /// Notes a change for the refresh under way.
    fn touch(&mut self, id: &MessageId) {
        let shown = self.messages.iter().any(|m| &m.id == id);
        if let Some(r) = &mut self.refresh {
            r.changed(id, shown);
        }
    }

    /// Returns the id to page before, or `None` if nothing should be requested now.
    pub fn begin_load_older(&mut self) -> Option<MessageId> {
        if !self.loaded || !self.has_more || self.loading_older {
            return None;
        }
        let first = self
            .messages
            .iter()
            .find(|m| !matches!(m.delivery, Delivery::Sending | Delivery::Failed(_)))?;
        self.loading_older = true;
        Some(first.id.clone())
    }

    pub fn apply_older(&mut self, page: MessagePage) {
        if std::mem::take(&mut self.drop_older) {
            self.loading_older = false;
            return;
        }
        let mut older: Vec<Message> = page
            .messages
            .into_iter()
            .filter(|p| !self.messages.iter().any(|m| m.id == p.id))
            .collect();
        older.append(&mut self.messages);
        self.messages = older;
        self.has_more = page.has_more;
        self.loading_older = false;
    }

    pub fn older_failed(&mut self) {
        self.loading_older = false;
        self.drop_older = false;
    }

    /// Replaces the window with the page around `id`. `false` if the page lacks the message
    /// (nothing changes then).
    pub fn apply_around(&mut self, id: &MessageId, page: AroundPage, now: Millis) -> bool {
        if !page.messages.iter().any(|m| &m.id == id) {
            return false;
        }
        self.messages = page.messages;
        self.has_more = page.has_older;
        self.has_newer = page.has_newer;
        self.loading_older = false;
        self.loaded = true;
        self.refresh = None;
        self.mark(id, now)
    }

    /// Highlights `id`; `false` if it is not loaded.
    fn mark(&mut self, id: &MessageId, now: Millis) -> bool {
        let loaded = self.messages.iter().any(|m| &m.id == id);
        if loaded {
            self.highlight = Some((id.clone(), now + HIGHLIGHT_MS));
        }
        loaded
    }

    /// The message to draw highlighted at `now`.
    pub fn highlighted(&self, now: Millis) -> Option<&MessageId> {
        self.highlight
            .as_ref()
            .filter(|(_, until)| now < *until)
            .map(|(id, _)| id)
    }

    /// Returns `false` if the message was already present, or the window ends before newer
    /// messages (they come with the jump back to the present).
    pub fn push_incoming(&mut self, msg: Message) -> bool {
        if self.has_newer || self.messages.iter().any(|m| m.id == msg.id) {
            return false;
        }
        self.messages.push(msg);
        true
    }

    pub fn push_pending(&mut self, msg: Message) {
        self.messages.push(msg);
    }

    /// Replaces the optimistic copy `client_id` with the stored message.
    pub fn reconcile(&mut self, client_id: &MessageId, mut sent: Message) {
        sent.delivery = Delivery::Sent;
        let already = self.messages.iter().any(|m| m.id == sent.id);
        let Some(pos) = self.messages.iter().position(|m| &m.id == client_id) else {
            if !already {
                self.messages.push(sent);
            }
            return;
        };
        if already {
            self.messages.remove(pos);
        } else {
            self.messages[pos] = sent;
        }
    }

    pub fn mark_failed(&mut self, client_id: &MessageId, reason: String) {
        if let Some(m) = self.messages.iter_mut().find(|m| &m.id == client_id) {
            m.delivery = Delivery::Failed(reason);
        }
    }

    pub fn restart_send(&mut self, client_id: &MessageId) {
        if let Some(m) = self.messages.iter_mut().find(|m| &m.id == client_id) {
            m.delivery = Delivery::Sending;
        }
    }

    pub fn set_delivery(&mut self, id: &MessageId, delivery: Delivery) {
        if let Some(m) = self.messages.iter_mut().find(|m| &m.id == id) {
            m.delivery = delivery;
        }
    }

    /// Swaps a shown message for a newer copy of it.
    pub fn replace(&mut self, msg: Message) {
        self.touch(&msg.id);
        if let Some(m) = self.messages.iter_mut().find(|m| m.id == msg.id) {
            *m = msg;
        }
    }

    pub fn edit(&mut self, id: &MessageId, content: String) {
        self.touch(id);
        if let Some(m) = self.messages.iter_mut().find(|m| &m.id == id) {
            m.content = content;
            m.edited = true;
        }
    }

    pub fn mark_device(&mut self, id: &MessageId, device: Option<DeviceMark>) {
        if let Some(r) = &mut self.refresh {
            r.marked(id);
        }
        if let Some(m) = self.messages.iter_mut().find(|m| &m.id == id) {
            m.device = device;
        }
    }

    pub fn delete(&mut self, id: &MessageId) {
        if let Some(r) = &mut self.refresh {
            r.removed(id);
        }
        self.messages.retain(|m| &m.id != id);
    }

    pub fn get(&self, id: &MessageId) -> Option<&Message> {
        self.messages.iter().find(|m| &m.id == id)
    }

    /// Applies a reaction change; idempotent. Returns whether anything changed.
    #[cfg(test)]
    pub fn apply_reaction(
        &mut self,
        id: &MessageId,
        emoji: &str,
        user: &UserId,
        added: bool,
    ) -> bool {
        self.apply_tagged(id, emoji, None, &[], user, added, &UserId::new(""))
    }

    /// The same for the reaction `tag`, with the pictures that came with the change. `me` is
    /// this account.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_tagged(
        &mut self,
        id: &MessageId,
        emoji: &str,
        tag: Option<&str>,
        pictures: &[Picture],
        user: &UserId,
        added: bool,
        me: &UserId,
    ) -> bool {
        let shown = self.messages.iter().any(|m| &m.id == id);
        if let Some(r) = &mut self.refresh {
            r.reacted(id, shown);
        }
        (self.messages.iter_mut().find(|m| &m.id == id))
            .is_some_and(|m| apply_reaction_to(m, emoji, tag, pictures, user, added, me))
    }

    /// Replaces a reaction's users with the full list fetched from the host.
    pub fn set_reactors(&mut self, id: &MessageId, key: &str, users: Vec<UserId>) {
        if users.is_empty() {
            return;
        }
        if let Some(r) = self
            .messages
            .iter_mut()
            .find(|m| &m.id == id)
            .and_then(|m| {
                m.reactions
                    .iter_mut()
                    .find(|r| r.key() == key || r.emoji == key)
            })
        {
            r.users = users;
        }
    }

    /// Toggles `user`'s reaction. Returns the new state (`true` = now reacted).
    pub fn toggle_reaction(
        &mut self,
        id: &MessageId,
        emoji: &str,
        user: &UserId,
    ) -> Option<Toggled> {
        let done = toggled(self.get(id)?, emoji, user);
        let tag = done.tag.as_deref();
        self.apply_tagged(id, &done.emoji, tag, &[], user, done.added, user);
        Some(done)
    }
}

/// What pressing a reaction did: the reaction's emoji and tag, and whether it is added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toggled {
    pub emoji: String,
    pub tag: Option<String>,
    pub added: bool,
    /// The reaction's pictures, to put it back with if the server refuses.
    pub pictures: Vec<Picture>,
}

/// What pressing `key` does: a reaction's tag or emoji (this account's own first), else an emoji
/// nobody has reacted with yet. A custom emoji chosen by name never joins another's reaction: that
/// may show another picture, and the server compares them when no tag is given.
pub(crate) fn toggled(m: &Message, key: &str, user: &UserId) -> Toggled {
    let mine = |r: &&Reaction| r.users.contains(user);
    let custom = crate::expressions::parse_token(key).is_some();
    let found = (m.reactions.iter().find(|r| r.tag.as_deref() == Some(key)))
        .or_else(|| m.reactions.iter().filter(|r| r.emoji == key).find(mine))
        .or_else(|| (m.reactions.iter()).find(|r| r.emoji == key && (!custom || r.tag.is_none())));
    Toggled {
        emoji: found.map_or_else(|| key.to_owned(), |r| r.emoji.clone()),
        tag: found.and_then(|r| r.tag.clone()),
        added: !found.is_some_and(|r| mine(&r)),
        pictures: found.map_or_else(Vec::new, |r| r.pictures.clone()),
    }
}

/// Applies a reaction change to one message; idempotent. Returns whether anything changed.
/// Without a `tag` it is the reaction of `emoji`.
pub(crate) fn apply_reaction_to(
    m: &mut Message,
    emoji: &str,
    tag: Option<&str>,
    pictures: &[Picture],
    user: &UserId,
    added: bool,
    me: &UserId,
) -> bool {
    let mine = user == me;
    let untagged = |r: &Reaction| r.tag.is_none() && r.emoji == emoji;
    // An own unconfirmed one may turn out to be a reaction that is already there.
    if mine && added && tag.is_some() && m.reactions.iter().any(|r| r.tag.as_deref() == tag) {
        for r in m.reactions.iter_mut().filter(|r| untagged(r)) {
            r.users.retain(|u| u != user);
        }
        m.reactions.retain(|r| !r.users.is_empty());
    }
    let all = &m.reactions;
    let pos = match tag {
        Some(t) => (all.iter().position(|r| r.tag.as_deref() == Some(t)))
            // An own new one has no tag until the server says it.
            .or_else(|| all.iter().position(|r| mine && untagged(r))),
        None => (all.iter())
            .position(|r| r.emoji == emoji && !added && r.users.contains(user))
            .or_else(|| {
                let own = mine && added && crate::expressions::parse_token(emoji).is_some();
                (all.iter()).position(|r| {
                    r.emoji == emoji && (!own || r.tag.is_none() || r.users.contains(user))
                })
            }),
    };
    if let Some(i) = pos {
        let r = &mut m.reactions[i];
        if r.tag.is_none() {
            r.tag = tag.map(str::to_owned);
        }
        r.add_pictures(pictures);
    }
    match (pos, added) {
        (Some(i), true) if !m.reactions[i].users.contains(user) => {
            // A reactor we could not name yet is now known: it was one of the unnamed. This
            // account is always named, so it never was.
            if !mine && let Some(p) = m.reactions[i].users.iter().position(is_placeholder) {
                m.reactions[i].users.remove(p);
            }
            m.reactions[i].users.push(user.clone());
            true
        }
        (None, true) => {
            m.reactions.push(Reaction {
                tag: tag.map(str::to_owned),
                pictures: pictures.to_vec(),
                emoji: emoji.to_owned(),
                users: vec![user.clone()],
            });
            true
        }
        (Some(i), false) if m.reactions[i].users.contains(user) => {
            m.reactions[i].users.retain(|u| u != user);
            if m.reactions[i].users.is_empty() {
                m.reactions.remove(i);
            }
            true
        }
        // Somebody we never named took their reaction back.
        (Some(i), false) if m.reactions[i].unresolved() => {
            if let Some(p) = m.reactions[i].users.iter().position(is_placeholder) {
                m.reactions[i].users.remove(p);
            }
            if m.reactions[i].users.is_empty() {
                m.reactions.remove(i);
            }
            true
        }
        _ => false,
    }
}

// ---- typing ----

#[derive(Debug, Default)]
struct Typing {
    seen: HashMap<(ChannelId, UserId), Millis>,
}

/// What a person's colour is made from: the persona where one is presented (the account would
/// tell whose it is), else the account's address. The web app uses the same (`personaSeed`).
pub fn colour_seed(user: &User) -> String {
    match &user.persona {
        Some(p) if !p.pid.is_empty() => format!("persona:{}", p.pid),
        _ => user.id.0.clone(),
    }
}

pub fn typing_text(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [a] => Some(format!("{a} is typing...")),
        [a, b] => Some(format!("{a} and {b} are typing...")),
        _ => Some("Several people are typing...".to_owned()),
    }
}

// ---- navigation ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nav {
    Home,
    Dm(ChannelId),
    Channel(CommunityId, ChannelId),
}

/// A step in the back/forward history: where the user is, and the thread open beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub nav: Nav,
    pub thread: Option<crate::backend::ThreadId>,
}

/// Work the app must do after a state transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    LoadMessages {
        channel: ChannelId,
        before: Option<MessageId>,
    },
    LoadCommunity(CommunityId),
    LoadDms,
    /// Load the messages of the open thread again.
    ReloadThread(ChannelId, crate::backend::ThreadId),
    /// List the communities and the servers that do not answer again.
    ListCommunities,
    /// List the newest messages of a channel again and merge them into what is shown.
    CatchUp {
        channel: ChannelId,
    },
    MarkRead {
        channel: ChannelId,
        up_to: MessageId,
    },
    /// Ask the host where the others stopped reading (read receipts).
    LoadReceipts {
        channel: ChannelId,
    },
    /// List how the people of a DM changed.
    LoadPeople(ChannelId),
    /// The kept texts of a DM's accepted requests.
    LoadRequestTexts(ChannelId),
    LoadHeld(ChannelId),
    /// List the pinned messages of a channel (spec §2.17).
    LoadPins(ChannelId),
    /// Load the notification settings again (§2.21.3).
    LoadNotifications,
    /// List the threads of a channel (harmony-chat §2.18).
    LoadThreads(ChannelId),
    /// Open a thread in the panel and load its messages (going back or forward to it).
    OpenThread(ChannelId, crate::backend::ThreadId),
    /// The member read a thread up to a message.
    MarkThreadRead {
        channel: ChannelId,
        thread: crate::backend::ThreadId,
        up_to: MessageId,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemberGroup {
    pub title: String,
    pub color: Option<[u8; 3]>,
    pub members: Vec<UserId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SwitcherHit {
    pub label: String,
    pub context: String,
    pub target: Nav,
    /// Not a place: "Write to" this address.
    pub write: Option<String>,
}

/// The server part of an address: `ada@b.test:8443` is `b.test:8443`.
fn host_of(handle: &str) -> &str {
    handle.rsplit_once('@').map_or("", |(_, h)| h)
}

/// How many places the search lists.
const MAX_PLACES: usize = 30;

/// How many marks for the devices of messages are kept.
const MAX_MARKS: usize = 5000;

/// A place people show in: a community or a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Spot {
    Community(CommunityId),
    Dm(ChannelId),
}

/// What [`Chat::lookup`] finds of somebody in a place.
enum Looked<'a> {
    /// As the place shows them (a persona or a nick).
    Face(&'a User),
    /// As `users` has them, if it has.
    Root(Option<&'a User>),
    /// Nothing is known of them there.
    Stranger,
}

/// Somebody a place says nothing of: the name in their address, which shows anyway, and nothing
/// of their account.
fn by_address(id: &UserId) -> User {
    User {
        id: id.clone(),
        name: id.0.split('@').next().unwrap_or_default().to_owned(),
        handle: id.0.clone(),
        presence: Presence::Offline,
        status: crate::status::UserStatus::default(),
        avatar: None,
        bot: false,
        persona: None,
    }
}

/// A field a message is written in; each has channel picks of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The message box of a conversation, in the middle or beside.
    Draft,
    /// The thread panel's message box.
    Thread,
    /// The message being edited in the thread panel.
    ThreadEdit,
}

/// The channels picked or linked in a field, and the text it held when last seen.
struct Picks {
    nav: Nav,
    field: Field,
    text: String,
    list: Vec<richtext::ChannelPick>,
}

pub struct Chat {
    pub me: User,
    /// The status chosen on this computer. `me.presence` is what others see, which another
    /// device can make different.
    pub choice: Presence,
    users: HashMap<UserId, User>,
    /// Who was last seen in which community or conversation, also after leaving it: how they
    /// show there if not as `users` has them (a persona, harmony-chat §2.11, or a nick), else
    /// `None`. Whoever is not in here is not known to have been there. Never holds a nick
    /// outside its community, and goes with the session.
    seen: HashMap<Spot, HashMap<UserId, Option<User>>>,
    pub communities: Vec<Community>,
    /// How the rail is arranged: communities and folders, and the folder that is open.
    pub rail: Rail,
    details: HashMap<CommunityId, CommunityDetail>,
    pub dms: Vec<DmChannel>,
    /// Who of a new group has had no request, by conversation, as long as the app runs.
    pub not_asked: HashMap<ChannelId, Vec<UserId>>,
    timelines: HashMap<ChannelId, Timeline>,
    /// The newest message that came in for a conversation, threads aside.
    newest: HashMap<ChannelId, MessageId>,
    /// How far each conversation was read on another device.
    read_up_to: HashMap<ChannelId, MessageId>,
    /// The emoji usable in each conversation that was asked about.
    usable: HashMap<ChannelId, Vec<EmojiGroup>>,
    usable_asked: HashSet<ChannelId>,
    /// A send goes on with the answer it asked for: it does not ask again.
    pub usable_answered: bool,
    pub nav: Nav,
    history: crate::navhistory::NavHistory<Place>,
    /// Where the user went last, for the empty quick search; saved per profile.
    recent: crate::recent::Recent,
    last_channel: HashMap<CommunityId, ChannelId>,
    collapsed: HashSet<CategoryId>,
    /// The open menu of a channel or category in the sidebar.
    pub channel_menu: Option<crate::chanlayout::MenuTarget>,
    /// Where the pointer was when that menu opened; it is drawn there.
    pub channel_menu_at: iced::Point,
    /// Channels picked from the suggestions, or already linked, for what is being written.
    channel_picks: Vec<Picks>,
    /// A channel or category being pressed or dragged in the sidebar.
    pub chan_drag: Option<crate::chanlayout::ChanDrag>,
    /// The channels the user pinned, per community, in their order (may name gone channels).
    pinned: HashMap<CommunityId, Vec<ChannelId>>,
    typing: Typing,
    pub receipts: Receipts,
    last_typing_sent: Option<Millis>,
    /// Hosts that limit this account because its home server cannot be reached.
    host_modes: std::collections::BTreeMap<String, HostMode>,
    /// The other servers that do not answer.
    down: std::collections::BTreeSet<String>,
    /// When slow mode lets this account write again, by channel.
    slow_until: HashMap<ChannelId, Millis>,
    /// How the people of the DMs looked at changed, the oldest first.
    pub people_changes: HashMap<ChannelId, Vec<crate::calls::PeopleChange>>,
    /// Shown at the start of a DM until the messages themselves can be read.
    pub request_texts: HashMap<ChannelId, Vec<crate::backend::RequestText>>,
    /// The chats in which nothing can be sent, with the line that says why.
    pub held: HashMap<ChannelId, String>,
    /// The pinned messages of the channels looked at, newest pin first.
    pins: HashMap<ChannelId, Vec<Pin>>,
    /// The marks the client library told, by message, and in which order.
    marks: HashMap<(ChannelId, MessageId), DeviceMark>,
    mark_order: std::collections::VecDeque<(ChannelId, MessageId)>,
    /// Threads and forum posts of the channels looked at, and the open thread.
    pub threads: crate::threads::Threads,
    /// The notification settings of the user (§2.21.3).
    pub notif: crate::notif::Settings,
    /// Channels shown in an unfolded extra chat lane: read like the open one.
    watching: HashSet<ChannelId>,
    /// The direct messages were listed (so a DM that is not among them is gone).
    pub dms_loaded: bool,
    /// The blocked people; empty, so nothing is hidden, until the list is read.
    blocked: HashSet<UserId>,
    /// Counts the blocks and unblocks made here.
    blocks_rev: u64,
    /// Hidden messages that were asked for with "Show", until their chat is left.
    shown: HashSet<(ChannelId, MessageId)>,
}

impl Chat {
    pub fn new(me: User) -> Self {
        let mut users = HashMap::new();
        users.insert(me.id.clone(), me.clone());
        Self {
            choice: me.presence,
            me,
            users,
            seen: HashMap::new(),
            communities: vec![],
            rail: Rail::default(),
            details: HashMap::new(),
            dms: vec![],
            not_asked: HashMap::new(),
            timelines: HashMap::new(),
            newest: HashMap::new(),
            read_up_to: HashMap::new(),
            usable: HashMap::new(),
            usable_asked: HashSet::new(),
            usable_answered: false,
            nav: Nav::Home,
            history: crate::navhistory::NavHistory::default(),
            recent: crate::prefs::load_recent_channels(),
            last_channel: HashMap::new(),
            collapsed: HashSet::new(),
            channel_menu: None,
            channel_menu_at: iced::Point::ORIGIN,
            channel_picks: Vec::new(),
            chan_drag: None,
            pinned: HashMap::new(),
            typing: Typing::default(),
            receipts: Receipts::new(),
            last_typing_sent: None,
            host_modes: std::collections::BTreeMap::new(),
            down: std::collections::BTreeSet::new(),
            slow_until: HashMap::new(),
            people_changes: HashMap::new(),
            request_texts: HashMap::new(),
            held: HashMap::new(),
            pins: HashMap::new(),
            marks: HashMap::new(),
            mark_order: std::collections::VecDeque::new(),
            threads: crate::threads::Threads::default(),
            notif: crate::notif::Settings::default(),
            watching: HashSet::new(),
            dms_loaded: false,
            blocked: HashSet::new(),
            blocks_rev: 0,
            shown: HashSet::new(),
        }
    }

    // -- data in --

    pub fn set_communities(&mut self, list: Vec<Community>) {
        self.communities = list;
        self.sync_rail();
    }

    pub fn add_community(&mut self, c: Community) {
        if let Some(old) = self.communities.iter_mut().find(|x| x.id == c.id) {
            // The name or the icon may have changed.
            *old = c;
        } else {
            self.communities.push(c);
            self.sync_rail();
        }
    }

    fn sync_rail(&mut self) {
        let ids: Vec<CommunityId> = self.communities.iter().map(|c| c.id.clone()).collect();
        self.rail.sync(&ids);
    }

    /// Takes the arrangement of the rail the backend remembers.
    pub fn set_rail_layout(&mut self, layout: Vec<crate::backend::RailEntry>) {
        let ids: Vec<CommunityId> = self.communities.iter().map(|c| c.id.clone()).collect();
        self.rail.set_layout(layout, &ids);
    }

    /// Takes the pinned channels the backend remembers (all communities).
    pub fn set_pinned_channels(&mut self, pins: HashMap<CommunityId, Vec<ChannelId>>) {
        self.pinned = pins;
    }

    /// The pins of a community that still name a channel the user sees, in their order.
    fn live_pins(&self, g: &CommunityId) -> Vec<ChannelId> {
        let Some(detail) = self.details.get(g) else {
            return vec![];
        };
        let pins = self.pinned.get(g).map_or(&[][..], Vec::as_slice);
        crate::pins::existing(pins, |id| {
            detail
                .categories
                .iter()
                .any(|c| c.channels.iter().any(|ch| &ch.id == id))
        })
    }

    /// The channels of the "Pinned" section of a community, in the user's order.
    pub fn pinned_channels(&self, g: &CommunityId) -> Vec<&Channel> {
        let Some(detail) = self.details.get(g) else {
            return vec![];
        };
        self.live_pins(g)
            .iter()
            .filter_map(|id| {
                detail
                    .categories
                    .iter()
                    .flat_map(|c| c.channels.iter())
                    .find(|ch| &ch.id == id)
            })
            .collect()
    }

    /// Applies `edit` to the live pins of a community. If it changed them, remembers the new
    /// list and returns it, to be saved.
    fn edit_pins(
        &mut self,
        g: &CommunityId,
        edit: impl FnOnce(&mut Vec<ChannelId>) -> bool,
    ) -> Option<Vec<ChannelId>> {
        let mut pins = self.live_pins(g);
        if !edit(&mut pins) {
            return None;
        }
        self.pinned.insert(g.clone(), pins.clone());
        Some(pins)
    }

    /// Pins a channel (at the end of the section). The new list to save, if it changed.
    pub fn pin_channel(&mut self, g: &CommunityId, id: &ChannelId) -> Option<Vec<ChannelId>> {
        self.edit_pins(g, |p| crate::pins::pin(p, id))
    }

    /// Unpins a channel. The new list to save, if it changed.
    pub fn unpin_channel(&mut self, g: &CommunityId, id: &ChannelId) -> Option<Vec<ChannelId>> {
        self.edit_pins(g, |p| crate::pins::unpin(p, id))
    }

    /// Moves a pinned channel up or down in the section. The new list to save, if it changed.
    pub fn move_pinned(
        &mut self,
        g: &CommunityId,
        id: &ChannelId,
        step: crate::chanlayout::Step,
    ) -> Option<Vec<ChannelId>> {
        self.edit_pins(g, |p| crate::pins::move_pin(p, id, step))
    }

    /// The name a user's profile gives them now. Where a place shows a nickname or a persona,
    /// that stays.
    pub fn set_name(&mut self, user: &UserId, name: &str) {
        let held = self.users.get(user).map(|u| u.name.clone());
        let old = held.unwrap_or_else(|| self.me.name.clone());
        let rename = |u: &mut User| {
            if u.id == *user && u.persona.is_none() && u.name == old {
                name.clone_into(&mut u.name);
            }
        };
        self.users.get_mut(user).into_iter().for_each(rename);
        rename(&mut self.me);
        for face in self.seen.values_mut().filter_map(|m| m.get_mut(user)) {
            face.iter_mut().for_each(rename);
        }
        for dm in &mut self.dms {
            dm.participants.iter_mut().for_each(rename);
        }
    }

    /// Sets or removes a user's profile picture.
    pub fn set_avatar(&mut self, user: &UserId, avatar: Option<String>) {
        if let Some(u) = self.users.get_mut(user) {
            u.avatar.clone_from(&avatar);
        }
        if *user == self.me.id {
            self.me.avatar = avatar;
        }
    }

    /// The picture of a user, if there is one: the persona's where one is presented.
    #[cfg(test)]
    pub fn avatar_of(&self, user: &UserId) -> Option<&str> {
        self.avatar_of_in(&self.nav, user)
    }

    /// As [`Chat::avatar_of`], for the conversation `nav`.
    pub fn avatar_of_in(&self, nav: &Nav, id: &UserId) -> Option<&str> {
        match self.lookup(nav, id) {
            Looked::Face(f) if f.persona.is_some() => f.avatar.as_deref(),
            Looked::Face(f) => self.users.get(id).unwrap_or(f).avatar.as_deref(),
            Looked::Root(u) => u.and_then(|u| u.avatar.as_deref()),
            Looked::Stranger => None,
        }
    }

    /// Where the pictures of `user` are kept: `None` for the home server, else a scope naming
    /// the actor (`@address`), because an actor's pictures live on its own server.
    fn picture_scope(&self, user: &User) -> Option<CommunityId> {
        (host_of(&user.handle) != host_of(&self.me.handle))
            .then(|| CommunityId::new(format!("@{}", user.handle)))
    }

    /// The pictures to show right now: community icons (with the community that keeps them)
    /// and avatars, without repeats.
    pub fn wanted_images(&self) -> Vec<(Option<CommunityId>, String)> {
        let mut out: Vec<(Option<CommunityId>, String)> = vec![];
        let mut add = |scope: Option<CommunityId>, id: &str| {
            if !out.iter().any(|(_, i)| i == id) {
                out.push((scope, id.to_owned()));
            }
        };
        for c in &self.communities {
            if let Some(icon) = &c.icon {
                add(Some(c.id.clone()), icon);
            }
        }
        // The open community's banner, above its channel list.
        if let Some(g) = self.current_community()
            && let Some(banner) = self.detail(g).and_then(|d| d.community.banner.as_deref())
        {
            add(Some(g.clone()), banner);
        }
        let mut people: Vec<&User> = self.users.values().collect();
        // Persona pictures: in the places that show them (communities and DMs).
        people.extend(
            self.seen
                .values()
                .flat_map(HashMap::values)
                .flatten()
                .filter(|u| u.persona.is_some()),
        );
        people.sort_by(|a, b| (&a.id, &a.avatar).cmp(&(&b.id, &b.avatar)));
        for u in people {
            if let Some(a) = &u.avatar {
                add(self.picture_scope(u), a);
            }
        }
        // Webhook pictures are web addresses: fetching one would tell that host who reads the
        // channel (spec §2.20.1), so webhooks get a letter avatar and nothing is fetched.
        out
    }

    /// (unread, mentions) over all the communities of a folder.
    pub fn folder_badge(&self, folder: &crate::backend::Folder, now: Millis) -> (u32, u32) {
        folder
            .communities
            .iter()
            .map(|c| self.community_badge(c, now))
            .fold((0, 0), |(u, m), (cu, cm)| (u + cu, m + cm))
    }

    pub fn is_blocked(&self, user: &UserId) -> bool {
        self.blocked.contains(user)
    }

    pub fn blocked(&self) -> &HashSet<UserId> {
        &self.blocked
    }

    /// The blocked people, by address.
    pub fn blocked_people(&self) -> Vec<&UserId> {
        let mut out: Vec<&UserId> = self.blocked.iter().collect();
        out.sort_by_key(|u| u.0.as_str());
        out
    }

    /// What a read of the list starts from, for [`Chat::take_blocks`].
    pub fn blocks_rev(&self) -> u64 {
        self.blocks_rev
    }

    /// The list as read; one asked for before a block or unblock made here is not taken,
    /// which `false` says.
    pub fn take_blocks(&mut self, rev: u64, list: Vec<UserId>) -> bool {
        let current = rev == self.blocks_rev;
        if current {
            self.blocked = list.into_iter().collect();
            self.leave_blocked_dm();
        }
        current
    }

    /// A block was made that is not in the list yet: reads under way are outdated.
    pub fn blocks_changed(&mut self) {
        self.blocks_rev += 1;
    }

    /// A block or unblock made here.
    pub fn set_block(&mut self, user: &UserId, on: bool) {
        self.blocks_rev += 1;
        if on {
            self.blocked.insert(user.clone());
            self.leave_blocked_dm();
        } else {
            self.blocked.remove(user);
        }
    }

    fn leave_blocked_dm(&mut self) {
        if matches!(&self.nav, Nav::Dm(c) if self.is_blocked_dm(c)) {
            self.go_home();
        }
    }

    /// Whether the conversation is one of only the two of you with a blocked person.
    pub fn is_blocked_dm(&self, channel: &ChannelId) -> bool {
        self.dm(channel)
            .is_some_and(|d| crate::wayout::is_blocked_dm(d, &self.blocked))
    }

    /// The conversations to list: not those with only a blocked person in them.
    pub fn listed_dms(&self) -> impl Iterator<Item = &DmChannel> {
        self.dms
            .iter()
            .filter(|d| !crate::wayout::is_blocked_dm(d, &self.blocked))
    }

    /// Whether the message is from a blocked person, shown or not.
    pub fn by_blocked(&self, m: &Message) -> bool {
        crate::wayout::is_blocked_message(m, &self.blocked, &self.me.id)
    }

    /// Whether the message shows as a line in its place.
    pub fn hides(&self, m: &Message) -> bool {
        self.by_blocked(m) && !self.is_shown(&m.channel, &m.id)
    }

    /// Whether "Show" was pressed for the message.
    pub fn is_shown(&self, channel: &ChannelId, id: &MessageId) -> bool {
        self.shown.contains(&(channel.clone(), id.clone()))
    }

    pub fn show_blocked(&mut self, channel: &ChannelId, ids: impl IntoIterator<Item = MessageId>) {
        self.shown
            .extend(ids.into_iter().map(|id| (channel.clone(), id)));
    }

    /// Hides again what was shown in chats that are not on screen.
    fn forget_shown(&mut self) {
        let mut shown = std::mem::take(&mut self.shown);
        shown.retain(|(c, _)| self.is_viewing(c));
        self.shown = shown;
    }

    /// Forgets a community that is gone, or that this account is no longer in. If it was open,
    /// the view goes Home: nothing that was there is left to continue with.
    pub fn remove_community(&mut self, id: &CommunityId) -> Vec<Effect> {
        let was_open = self.current_community() == Some(id);
        self.communities.retain(|c| &c.id != id);
        self.rail.forget(id);
        self.sync_rail();
        self.last_channel.remove(id);
        if let Some(d) = self.details.remove(id) {
            for ch in d.categories.iter().flat_map(|c| c.channels.iter()) {
                self.timelines.remove(&ch.id);
            }
        }
        if was_open {
            self.go_home();
        }
        vec![]
    }

    pub fn set_detail(&mut self, detail: CommunityDetail) {
        for u in &detail.users {
            self.users.insert(u.id.clone(), u.as_root());
        }
        let nicks: HashMap<&UserId, &str> = detail
            .members
            .iter()
            .filter_map(|m| Some((&m.user, m.nick.as_deref()?.trim())))
            .filter(|(_, n)| !n.is_empty())
            .collect();
        let seen = self
            .seen
            .entry(Spot::Community(detail.community.id.clone()))
            .or_default();
        for u in &detail.users {
            let nick = nicks.get(&u.id);
            let face = (u.persona.is_some() || nick.is_some()).then(|| {
                let mut face = u.clone();
                if let Some(n) = nick {
                    (*n).clone_into(&mut face.name);
                }
                face
            });
            seen.insert(u.id.clone(), face);
        }
        // Unread counters are local state once loaded; keep them across refreshes.
        let old = self.details.get(&detail.community.id);
        let mut detail = detail;
        if let Some(old) = old {
            for ch in detail
                .categories
                .iter_mut()
                .flat_map(|c| c.channels.iter_mut())
            {
                if let Some(prev) = old
                    .categories
                    .iter()
                    .flat_map(|c| c.channels.iter())
                    .find(|p| p.id == ch.id)
                {
                    ch.unread = prev.unread;
                    ch.mentions = prev.mentions;
                }
            }
        }
        if let Some(c) = self
            .communities
            .iter_mut()
            .find(|c| c.id == detail.community.id)
        {
            c.clone_from(&detail.community);
        }
        self.details.insert(detail.community.id.clone(), detail);
    }

    pub fn set_dms(&mut self, mut dms: Vec<DmChannel>) {
        // The list leaves out what a server that does not answer keeps.
        let kept: Vec<DmChannel> = self
            .dms
            .iter()
            .filter(|d| {
                !dms.iter().any(|x| x.id == d.id)
                    && match &d.host {
                        Some(host) => self.down.contains(host),
                        // Without word of it, a server of one of its people is taken.
                        None => d
                            .participants
                            .iter()
                            .any(|u| self.down.contains(host_of(&u.handle))),
                    }
            })
            .cloned()
            .collect();
        dms.extend(kept);
        for d in &dms {
            self.see_dm(d);
        }
        self.dms = dms;
        self.sort_dms();
        self.dms_loaded = true;
        self.leave_blocked_dm();
    }

    /// The newest message first; one that is only being written to somebody new stays on top.
    fn sort_dms(&mut self) {
        self.dms.sort_by_key(|d| {
            let begun = d.status != crate::backend::DmStatus::Draft;
            (begun, std::cmp::Reverse(d.last_activity))
        });
    }

    /// Notes who is in a conversation, and how it shows them.
    fn see_dm(&mut self, dm: &DmChannel) {
        let seen = self.seen.entry(Spot::Dm(dm.id.clone())).or_default();
        for u in &dm.participants {
            self.users.insert(u.id.clone(), u.as_root());
            seen.insert(u.id.clone(), u.persona.is_some().then(|| u.clone()));
        }
    }

    pub fn add_dm(&mut self, dm: DmChannel) {
        // One that is there already stays as it is.
        if self.dm(&dm.id).is_none() {
            self.see_dm(&dm);
        } else {
            for u in &dm.participants {
                self.users.insert(u.id.clone(), u.as_root());
            }
        }
        // The first message turned a draft into the real conversation.
        if dm.status != crate::backend::DmStatus::Draft {
            let with: Vec<_> = dm.participants.iter().map(|u| u.id.clone()).collect();
            self.dms.retain(|d| {
                d.status != crate::backend::DmStatus::Draft
                    || !d.participants.iter().all(|p| with.contains(&p.id))
            });
        }
        if !self.dms.iter().any(|d| d.id == dm.id) {
            self.dms.insert(0, dm);
        }
    }

    /// Names the users of a reaction after they were fetched, and keeps them for later.
    pub fn set_reactors(
        &mut self,
        channel: &ChannelId,
        id: &MessageId,
        emoji: &str,
        who: Vec<User>,
    ) {
        for u in &who {
            self.users.insert(u.id.clone(), u.clone());
        }
        let ids: Vec<UserId> = who.into_iter().map(|u| u.id).collect();
        self.threads.set_reactors(id, emoji, ids.clone());
        if let Some(t) = self.timelines.get_mut(channel) {
            t.set_reactors(id, emoji, ids);
        }
    }

    /// "You, Ada and 2 others": who reacted, for a tooltip.
    pub fn reactor_names(&self, nav: &Nav, r: &Reaction) -> String {
        let mut names: Vec<String> = vec![];
        let mut unnamed = 0;
        for u in &r.users {
            if *u == self.me.id {
                names.insert(0, "You".to_owned());
            } else if is_placeholder(u) {
                unnamed += 1;
            } else {
                names.push(self.user_name_in(nav, u));
            }
        }
        match (names.as_slice(), unnamed) {
            ([], 0) => String::new(),
            ([], n) => format!("{n} {}", if n == 1 { "person" } else { "people" }),
            (all, 0) if all.len() == 1 => all[0].clone(),
            (all, 0) => format!(
                "{} and {}",
                all[..all.len() - 1].join(", "),
                all[all.len() - 1]
            ),
            (all, n) => format!(
                "{} and {n} other{}",
                all.join(", "),
                if n == 1 { "" } else { "s" }
            ),
        }
    }

    /// People who can be mentioned where the user is: the members of the open community, or
    /// the other people of the open conversation. Names starting with `query` come first.
    #[cfg(test)]
    pub fn mention_candidates(&self, query: &str) -> Vec<Mentionable> {
        self.mention_candidates_in(&self.nav, query)
    }

    /// As [`Chat::mention_candidates`], for the conversation `nav` (an extra lane's).
    pub fn mention_candidates_in(&self, nav: &Nav, query: &str) -> Vec<Mentionable> {
        let people: Vec<Mentionable> = self.mentionables(nav);
        richtext::suggestions(query, &people, 8)
            .into_iter()
            .cloned()
            .collect()
    }

    /// The emoji offered for `:query` in the conversation `nav`: custom emoji of all communities,
    /// those that can be sent there first, then Unicode ones.
    pub fn emoji_candidates_in(&self, nav: &Nav, query: &str) -> Vec<crate::expressions::Pick> {
        use crate::expressions::{Pick, search_emoji};
        let (mut picks, mut blocked) = (Vec::new(), Vec::new());
        for group in self.emoji_groups(nav) {
            let origin = crate::expressions::Origin {
                community: group.community,
                name: group.name,
                sendable: group.sendable,
            };
            let found = search_emoji(query, &group.emoji)
                .into_iter()
                .filter_map(|p| match p {
                    Pick::Custom(e) if group.own => Some(Pick::Custom(e)),
                    Pick::Custom(e) => Some(Pick::Foreign(e, origin.clone())),
                    _ => None,
                });
            if group.sendable {
                picks.extend(found);
            } else {
                blocked.extend(found);
            }
        }
        picks.append(&mut blocked);
        picks.extend(search_emoji(query, &[]));
        picks.truncate(EMOJI_SUGGESTIONS);
        picks
    }

    /// People, and in a community also its roles and `@everyone`. Roles that are not
    /// mentionable, and `@everyone`, are offered only with `MENTION_EVERYONE` (spec §2.5.1); the
    /// host enforces the same.
    fn mentionables(&self, nav: &Nav) -> Vec<Mentionable> {
        let mut out = self.mentionable_people(nav);
        if let Nav::Channel(g, _) = nav {
            if let Some(d) = self.details.get(g) {
                let all = d.perms.mention_everyone;
                out.extend(
                    d.roles
                        .iter()
                        .filter(|r| r.id.0 != g.0 && (r.mentionable || all))
                        .map(|r| Mentionable::role(r.id.clone(), r.name.clone(), r.color)),
                );
                if all {
                    out.push(Mentionable::everyone());
                }
            }
        }
        out
    }

    fn mentionable_people(&self, nav: &Nav) -> Vec<Mentionable> {
        let users: Vec<&User> = match nav {
            Nav::Channel(g, _) => self
                .details
                .get(g)
                .map(|d| d.users.iter().collect())
                .unwrap_or_default(),
            Nav::Dm(c) => self
                .dm(c)
                .map(|d| d.participants.iter().collect())
                .unwrap_or_default(),
            Nav::Home => vec![],
        };
        users
            .into_iter()
            .filter(|u| u.id != self.me.id)
            .map(|u| Mentionable::user(u.id.clone(), self.user_name_in(nav, &u.id)))
            .collect()
    }

    /// Message text for editing: `<@fid>` shown as `@Name`.
    #[cfg(test)]
    pub fn mention_text(&self, content: &str) -> String {
        self.mention_text_in(&self.nav, content)
    }

    /// As [`Chat::mention_text`], for the conversation `nav`.
    pub fn mention_text_in(&self, nav: &Nav, content: &str) -> String {
        let shown = richtext::to_display(
            content,
            |u| self.user_in(nav, u).map(|x| x.name.clone()),
            |r| self.role_name(r),
        );
        richtext::name_channels(&shown, |c| self.channel_name(c))
    }

    /// The name of a channel of any community, text or voice.
    pub fn channel_name(&self, id: &str) -> Option<String> {
        let id = ChannelId::new(id);
        self.details
            .values()
            .find_map(|d| {
                d.categories
                    .iter()
                    .flat_map(|c| c.channels.iter())
                    .chain(&d.voice)
                    .find(|c| c.id == id)
            })
            .map(|c| c.name.clone())
    }

    /// The channel links of a preview as `#name`, or `#unknown`.
    pub fn name_links(&self, content: &str) -> String {
        richtext::plain_with_channels(content, |c| self.channel_name(c), ToOwned::to_owned)
    }

    /// The channels `#` can link to: those of the community, in the order of the channel list.
    /// None in a DM.
    pub fn channel_mentionables(&self, nav: &Nav) -> Vec<Mentionable> {
        let Nav::Channel(g, _) = nav else {
            return Vec::new();
        };
        self.details.get(g).map_or_else(Vec::new, |d| {
            d.categories
                .iter()
                .flat_map(|c| c.channels.iter())
                .chain(&d.voice)
                .map(|c| Mentionable::channel(c.id.clone(), c.name.clone()))
                .collect()
        })
    }

    /// What tells channel `id` apart in the suggestions: whether it is a voice channel, and its
    /// category if another text channel has its name.
    pub fn channel_hint(&self, nav: &Nav, id: &ChannelId) -> (bool, Option<String>) {
        let Some(d) = (match nav {
            Nav::Channel(g, _) => self.details.get(g),
            _ => None,
        }) else {
            return (false, None);
        };
        if d.voice.iter().any(|c| c.id == *id) {
            return (true, None);
        }
        let all = || d.categories.iter().flat_map(|c| &c.channels);
        let category = all().find(|c| c.id == *id).and_then(|c| {
            let name = c.name.to_lowercase();
            (all().filter(|c| c.name.to_lowercase() == name).count() > 1)
                .then(|| d.categories.iter().find(|k| k.channels.contains(c)))?
                .map(|k| k.name.clone())
        });
        (false, category)
    }

    /// Remembers which channel suggestion `i` stands for, if it is one. `before` and `after` are
    /// the text of the field around what is being completed.
    pub fn note_pick(
        &mut self,
        nav: &Nav,
        field: Field,
        (before, after): (&str, &str),
        pop: &crate::app::MentionPopup,
        i: usize,
    ) {
        let Some(c) = pop.candidates.get(i) else {
            return;
        };
        let richtext::MentionKind::Channel(id) = &c.kind else {
            return;
        };
        let channels = self.channel_mentionables(nav);
        let pick = (c.name.clone(), id.clone());
        let at = self
            .channel_picks
            .iter()
            .position(|p| p.nav == *nav && p.field == field)
            .unwrap_or_else(|| {
                self.channel_picks.push(Picks {
                    nav: nav.clone(),
                    field,
                    text: String::new(),
                    list: Vec::new(),
                });
                self.channel_picks.len() - 1
            });
        let held = &mut self.channel_picks[at];
        // What the field holds once completed, so that the new link is not taken for a typed one.
        held.text = format!("{before}#{} {after}", c.name);
        richtext::add_pick(&mut held.list, before, after, &channels, pick);
    }

    /// Remembers the links of a message whose text goes into `field` (as [`Chat::edit_text_in`]).
    pub fn keep_picks(&mut self, nav: &Nav, field: Field, content: &str) {
        let (text, picks) = richtext::edit_text(content, &self.channel_mentionables(nav));
        self.channel_picks
            .retain(|p| p.nav != *nav || p.field != field);
        if !picks.is_empty() {
            self.channel_picks.push(Picks {
                nav: nav.clone(),
                field,
                text,
                list: picks,
            });
        }
    }

    /// Message text as it goes back into an input field: `<@fid>` shown as `@Name`, and `<#id>`
    /// as `#name` where that leads back to the channel.
    pub fn edit_text_in(&self, nav: &Nav, content: &str) -> String {
        let shown = richtext::to_display(
            content,
            |u| self.user_in(nav, u).map(|x| x.name.clone()),
            |r| self.role_name(r),
        );
        richtext::edit_text(&shown, &self.channel_mentionables(nav)).0
    }

    /// Brings the picks in line with what the fields hold now: `held` gives a field's text and
    /// where its cursor is, if known. An emptied or closed field forgets its picks.
    pub fn sync_picks(&mut self, held: impl Fn(&Nav, Field) -> Option<(String, Option<usize>)>) {
        let mut all = std::mem::take(&mut self.channel_picks);
        all.retain_mut(|p| {
            let Some((text, cursor)) = held(&p.nav, p.field) else {
                return false;
            };
            if text.trim().is_empty() {
                return false;
            }
            if text != p.text {
                let channels = self.channel_mentionables(&p.nav);
                richtext::picks_after_edit(&mut p.list, &channels, &p.text, &text, cursor);
                p.text = text;
            }
            true
        });
        self.channel_picks = all;
    }

    fn picks_of(&self, nav: &Nav, field: Field) -> &[richtext::ChannelPick] {
        self.channel_picks
            .iter()
            .find(|p| p.nav == *nav && p.field == field)
            .map_or(&[], |p| &p.list)
    }

    /// The new text of a message in `channel`, edited in `field`.
    pub fn resolve_edit(
        &self,
        channel: &ChannelId,
        field: Field,
        text: &str,
    ) -> richtext::Resolved {
        self.resolve_field(&self.nav_of(channel), field, text)
    }

    /// Turns what was typed into `field` into the text to send and who it mentions.
    pub fn resolve_field(&self, nav: &Nav, field: Field, text: &str) -> richtext::Resolved {
        richtext::resolve_linked(
            text,
            &self.mentionables(nav),
            &self.channel_mentionables(nav),
            self.picks_of(nav, field),
        )
    }

    /// The name of a role of any open community.
    pub fn role_name(&self, id: &RoleId) -> Option<String> {
        self.role(id).map(|r| r.name.clone())
    }

    /// A role of the open community, else of any community.
    pub fn role(&self, id: &RoleId) -> Option<&Role> {
        let open = self.current_community().and_then(|g| self.details.get(g));
        open.into_iter()
            .chain(self.details.values())
            .find_map(|d| d.roles.iter().find(|r| &r.id == id))
    }

    /// The roles the signed-in user has in the community of `channel`.
    fn my_roles_in(&self, channel: &ChannelId) -> Vec<RoleId> {
        self.details
            .values()
            .filter(|d| {
                d.categories
                    .iter()
                    .any(|c| c.channels.iter().any(|ch| &ch.id == channel))
            })
            .flat_map(|d| d.members.iter())
            .filter(|m| m.user == self.me.id)
            .flat_map(|m| m.roles.clone())
            .collect()
    }

    /// Turns what was typed into the text to send and who it mentions.
    pub fn resolve_mentions(&self, text: &str) -> richtext::Resolved {
        self.resolve_mentions_in(&self.nav, text)
    }

    /// As [`Chat::resolve_mentions`], for the conversation `nav`.
    pub fn resolve_mentions_in(&self, nav: &Nav, text: &str) -> richtext::Resolved {
        self.resolve_field(nav, Field::Draft, text)
    }

    /// The conversation a channel or DM id belongs to (the open one when it is not found).
    pub fn nav_of(&self, channel: &ChannelId) -> Nav {
        self.known_nav_of(channel)
            .unwrap_or_else(|| self.nav.clone())
    }

    pub fn known_nav_of(&self, channel: &ChannelId) -> Option<Nav> {
        if self.dm(channel).is_some() {
            return Some(Nav::Dm(channel.clone()));
        }
        self.details
            .iter()
            .find(|(_, d)| {
                d.categories
                    .iter()
                    .flat_map(|c| &c.channels)
                    .chain(&d.voice)
                    .any(|ch| &ch.id == channel)
            })
            .map(|(g, _)| Nav::Channel(g.clone(), channel.clone()))
    }

    // -- lookups --

    /// The user as shown where the user is looking: a member who presents a persona in the
    /// community in view (or the participant of the DM in view) appears as it.
    pub fn user(&self, id: &UserId) -> Option<Cow<'_, User>> {
        self.user_in(&self.nav, id)
    }

    /// As [`Chat::user`], for the conversation `nav`. Somebody who is no longer there is
    /// shown as last seen; see [`by_address`] for one never seen there.
    pub fn user_in(&self, nav: &Nav, id: &UserId) -> Option<Cow<'_, User>> {
        match self.lookup(nav, id) {
            Looked::Face(face) => Some(self.users.get(id).map_or_else(
                || Cow::Borrowed(face),
                |root| {
                    let mut u = root.clone();
                    u.name.clone_from(&face.name);
                    if face.persona.is_some() {
                        u.avatar.clone_from(&face.avatar);
                        u.persona.clone_from(&face.persona);
                    }
                    Cow::Owned(u)
                },
            )),
            Looked::Root(u) => u.map(Cow::Borrowed),
            Looked::Stranger => Some(Cow::Owned(by_address(id))),
        }
    }

    /// Somebody who is not (or not known to be) in the place `nav`: what it shows of them, and
    /// whether nothing else of their account may show beside that. `None` for whoever is there.
    pub fn gone_as(&self, nav: &Nav, id: &UserId) -> Option<(User, bool)> {
        let there = match nav {
            Nav::Channel(g, _) => self
                .details
                .get(g)
                .is_some_and(|d| d.users.iter().any(|u| &u.id == id)),
            Nav::Dm(c) => self
                .dm(c)
                .is_some_and(|d| d.participants.iter().any(|u| &u.id == id)),
            Nav::Home => true,
        };
        if there || *id == self.me.id {
            return None;
        }
        let user = self.user_in(nav, id)?.into_owned();
        let masked = user.persona.is_some() || matches!(self.lookup(nav, id), Looked::Stranger);
        Some((user, masked))
    }

    fn lookup(&self, nav: &Nav, id: &UserId) -> Looked<'_> {
        let spot = match nav {
            Nav::Channel(g, _) => Spot::Community(g.clone()),
            Nav::Dm(c) => Spot::Dm(c.clone()),
            Nav::Home => return Looked::Root(self.users.get(id)),
        };
        match self.seen.get(&spot).and_then(|m| m.get(id)) {
            Some(Some(face)) => Looked::Face(face),
            Some(None) => Looked::Root(self.users.get(id)),
            // One's own name may always show.
            None if *id == self.me.id => Looked::Root(self.users.get(id)),
            None => Looked::Stranger,
        }
    }

    /// Who rings, as the conversation that rings shows them.
    pub fn caller_name(&self, ring: &crate::calls::Ring) -> String {
        self.user_name_in(&self.nav_of(&ring.channel), &ring.from)
    }

    /// The voice snapshot names people by their account: the rooms and the pictures name them
    /// as the call's place does. In a place nothing is known of, everybody is a stranger, and a
    /// picture whose sender no room lists has no name of theirs.
    pub fn name_participants(&self, snap: &mut crate::voice::VoiceSnapshot) {
        let mut named = HashMap::new();
        for (channel, members) in &mut snap.rooms {
            // Not the place in view, as `nav_of` would have it: what that shows of somebody
            // says nothing of this one.
            let nav = self
                .known_nav_of(channel)
                .unwrap_or_else(|| Nav::Dm(channel.clone()));
            for m in members {
                if let Some(u) = self.user_in(&nav, &m.user) {
                    m.name.clone_from(&u.name);
                }
                named.insert(m.connection_id.clone(), m.name.clone());
            }
        }
        for t in &mut snap.tiles {
            t.name = named
                .get(&t.tile.connection_id)
                .map_or_else(|| "Someone".to_owned(), Clone::clone);
        }
    }

    /// What the colour of somebody without a picture is made from, where the user is looking.
    #[cfg(test)]
    pub fn seed_of(&self, id: &UserId) -> String {
        self.seed_of_in(&self.nav, id)
    }

    /// As [`Chat::seed_of`], for the conversation `nav`.
    pub fn seed_of_in(&self, nav: &Nav, id: &UserId) -> String {
        self.user_in(nav, id)
            .map_or_else(|| id.0.clone(), |u| colour_seed(&u))
    }

    /// The slash commands usable in the open community: those of bots that are still members.
    fn commands_here(&self, nav: &Nav) -> Vec<BotCommandInfo> {
        let Nav::Channel(g, _) = nav else {
            return Vec::new();
        };
        let Some(d) = self.details.get(g) else {
            return Vec::new();
        };
        d.integrations
            .commands
            .iter()
            .filter(|c| d.users.iter().any(|u| u.id == c.bot))
            .cloned()
            .collect()
    }

    /// Bot commands to offer for the word typed after the `/`.
    #[cfg(test)]
    pub fn command_candidates(&self, query: &str) -> Vec<BotCommandInfo> {
        self.command_candidates_in(&self.nav, query)
    }

    /// As [`Chat::command_candidates`], for the conversation `nav`.
    pub fn command_candidates_in(&self, nav: &Nav, query: &str) -> Vec<BotCommandInfo> {
        crate::integrations::filter_commands(
            &self.commands_here(nav),
            query,
            crate::integrations::POPUP_LIMIT,
        )
    }

    /// The command the text invokes, if it is a known one.
    pub fn parse_command(&self, text: &str) -> Option<CommandUseInfo> {
        self.parse_command_in(&self.nav, text)
    }

    /// As [`Chat::parse_command`], for the conversation `nav`.
    pub fn parse_command_in(&self, nav: &Nav, text: &str) -> Option<CommandUseInfo> {
        crate::integrations::parse_command(&self.commands_here(nav), text)
    }

    /// Who a message is from: a webhook's own name, else the user's name.
    pub fn author_name(&self, m: &Message) -> String {
        match &m.webhook {
            Some(w) => w.name.clone(),
            None => self.user_name_in(&self.nav_of(&m.channel), &m.author),
        }
    }

    /// The account's name, for lists of people that belong to no place (writing to somebody).
    pub fn account_name(&self, id: &UserId) -> String {
        self.user_name_in(&Nav::Home, id)
    }

    /// The conversation a profile page was opened from, as far as names go.
    pub fn scope_nav(&self, scope: &crate::backend::ProfileScope) -> Nav {
        match (&scope.community, &scope.dm) {
            (Some(g), _) => Nav::Channel(g.clone(), ChannelId::new(String::new())),
            (None, Some(c)) => Nav::Dm(c.clone()),
            (None, None) => Nav::Home,
        }
    }

    pub fn user_name(&self, id: &UserId) -> String {
        self.user_name_in(&self.nav, id)
    }

    /// As [`Chat::user_name`], for the conversation `nav`.
    pub fn user_name_in(&self, nav: &Nav, id: &UserId) -> String {
        if id.0.starts_with(crate::backend::WEBHOOK_AUTHOR_PREFIX) {
            return "Webhook".to_owned();
        }
        self.user_in(nav, id)
            .map_or_else(|| "Unknown user".to_owned(), |u| u.name.clone())
    }

    pub fn detail(&self, id: &CommunityId) -> Option<&CommunityDetail> {
        self.details.get(id)
    }

    pub fn timeline(&self, id: &ChannelId) -> Option<&Timeline> {
        self.timelines.get(id)
    }

    #[cfg(test)]
    pub(crate) fn timeline_mut(&mut self, id: &ChannelId) -> Option<&mut Timeline> {
        self.timelines.get_mut(id)
    }

    pub fn channel(&self, id: &ChannelId) -> Option<&Channel> {
        self.details
            .values()
            .flat_map(|d| d.categories.iter())
            .flat_map(|c| c.channels.iter())
            .find(|c| &c.id == id)
    }

    fn channel_mut(&mut self, id: &ChannelId) -> Option<&mut Channel> {
        self.details
            .values_mut()
            .flat_map(|d| d.categories.iter_mut())
            .flat_map(|c| c.channels.iter_mut())
            .find(|c| &c.id == id)
    }

    /// Moderation permissions of this account in the community of `channel`.
    pub fn perms_of_channel(&self, channel: &ChannelId) -> ModPerms {
        self.details
            .values()
            .find(|d| {
                d.categories
                    .iter()
                    .any(|c| c.channels.iter().any(|ch| &ch.id == channel))
            })
            .map_or_else(ModPerms::default, |d| d.perms)
    }

    /// Notes that a message went out in `channel`: slow mode holds the next one back.
    pub fn note_sent(&mut self, channel: &ChannelId, now: Millis) {
        let secs = self.channel(channel).map_or(0, |c| c.slowmode);
        if secs > 0 && !self.perms_of_channel(channel).bypass_slowmode {
            self.slow_until
                .insert(channel.clone(), now + Millis::from(secs) * 1000);
        }
    }

    /// Takes the wait out of a slow-mode refusal ("... wait N seconds ...").
    pub fn note_refused(&mut self, channel: &ChannelId, error: &str, now: Millis) {
        if !error.to_lowercase().contains("slow mode") {
            return;
        }
        let secs: Millis = error
            .split_whitespace()
            .find_map(|w| w.trim_matches(|c: char| !c.is_ascii_digit()).parse().ok())
            .unwrap_or(5);
        self.slow_until.insert(channel.clone(), now + secs * 1000);
    }

    /// Whole seconds (rounded up) until the composer of `channel` may send again.
    pub fn slow_remaining(&self, channel: &ChannelId, now: Millis) -> u64 {
        self.slow_until.get(channel).map_or(0, |until| {
            u64::try_from((until - now).max(0))
                .unwrap_or(0)
                .div_ceil(1000)
        })
    }

    /// Updates a channel's slow mode after it was changed here.
    pub fn set_slowmode(&mut self, channel: &ChannelId, seconds: u32) {
        if let Some(c) = self.channel_mut(channel) {
            c.slowmode = seconds;
        }
    }

    pub fn note_held(&mut self, channel: ChannelId, line: Option<String>) {
        match line {
            Some(line) => self.held.insert(channel, line),
            None => self.held.remove(&channel),
        };
    }

    /// What a notice calls these chats: the first by name, and how many more.
    pub fn chat_names(&self, channels: &[ChannelId]) -> Option<String> {
        let first = channels.first()?;
        let name = match (self.channel(first), self.dm(first)) {
            (Some(c), _) => format!("#{}", c.name),
            (None, Some(d)) => d.title(),
            (None, None) => return None,
        };
        Some(match channels.len() - 1 {
            0 => name,
            more => format!("{name} and {more} more"),
        })
    }

    pub fn dm(&self, id: &ChannelId) -> Option<&DmChannel> {
        self.dms.iter().find(|d| &d.id == id)
    }

    pub fn current_channel(&self) -> Option<&ChannelId> {
        match &self.nav {
            Nav::Home => None,
            Nav::Dm(c) | Nav::Channel(_, c) => Some(c),
        }
    }

    /// Whether the user is looking at the channel: it is the open one or shows in an extra lane.
    pub fn is_viewing(&self, channel: &ChannelId) -> bool {
        self.current_channel() == Some(channel) || self.watching.contains(channel)
    }

    /// Sets which channels are shown unfolded in extra lanes. A channel newly shown is opened
    /// like a selected one: its unread count clears, its messages load or are marked read.
    pub fn set_watching(&mut self, want: HashSet<ChannelId>) -> Vec<Effect> {
        let mut new: Vec<ChannelId> = want.difference(&self.watching).cloned().collect();
        new.sort();
        self.watching = want;
        let mut fx = vec![];
        for channel in new {
            if let Some(ch) = self.channel_mut(&channel) {
                ch.unread = 0;
                ch.mentions = 0;
            }
            if let Some(d) = self.dms.iter_mut().find(|d| d.id == channel) {
                d.unread = 0;
            }
            fx.extend(self.after_open(&channel));
        }
        fx
    }

    /// Whether the conversation has news (an unread count or mention) for a folded lane's strip.
    pub fn has_news(&self, channel: &ChannelId) -> bool {
        self.channel(channel)
            .is_some_and(|c| c.unread + c.mentions > 0)
            || self.dm(channel).is_some_and(|d| d.unread > 0)
    }

    pub fn current_community(&self) -> Option<&CommunityId> {
        match &self.nav {
            Nav::Channel(g, _) => Some(g),
            _ => None,
        }
    }

    /// (unread, mentions) summed over a community's channels, as the notification settings let
    /// them show (muted channels count only their mentions).
    pub fn community_badge(&self, id: &CommunityId, now: Millis) -> (u32, u32) {
        self.details.get(id).map_or((0, 0), |d| {
            d.categories
                .iter()
                .flat_map(|c| c.channels.iter())
                .map(|c| {
                    self.notif
                        .channel_badge(&c.id.0, Some(&id.0), (c.unread, c.mentions), now)
                })
                .fold((0, 0), |(u, m), (cu, cm)| (u + cu, m + cm))
        })
    }

    /// (unread, mentions) of a channel as the notification settings let it show.
    pub fn channel_badge(&self, g: &CommunityId, id: &ChannelId, now: Millis) -> (u32, u32) {
        self.channel(id).map_or((0, 0), |c| {
            self.notif
                .channel_badge(&id.0, Some(&g.0), (c.unread, c.mentions), now)
        })
    }

    /// The unread count of a DM as its notification setting lets it show.
    pub fn dm_badge(&self, d: &DmChannel, now: Millis) -> u32 {
        self.notif
            .channel_badge(&d.id.0, None, (d.unread, 0), now)
            .0
    }

    pub fn dm_unread_total(&self, now: Millis) -> u32 {
        self.listed_dms().map(|d| self.dm_badge(d, now)).sum()
    }

    pub fn community_muted(&self, g: &CommunityId, now: Millis) -> bool {
        self.notif.community(&g.0).muted(now)
    }

    pub fn channel_muted(&self, g: &CommunityId, id: &ChannelId, now: Millis) -> bool {
        self.notif.muted_in(&id.0, Some(&g.0), now)
    }

    // -- navigation --

    pub fn go_home(&mut self) {
        self.nav = Nav::Home;
        self.forget_shown();
    }

    pub fn select_community(&mut self, id: &CommunityId) -> Vec<Effect> {
        let Some(detail) = self.details.get(id) else {
            if self.unavailable(id).is_some() {
                self.nav = Nav::Channel(id.clone(), ChannelId::new(""));
                return vec![];
            }
            return vec![Effect::LoadCommunity(id.clone())];
        };
        let remembered = self
            .last_channel
            .get(id)
            .filter(|c| self.channel(c).is_some())
            .cloned();
        let first = detail
            .categories
            .iter()
            .flat_map(|c| c.channels.iter())
            .next()
            .map(|c| c.id.clone());
        if let Some(ch) = remembered.or(first) {
            return self.select_channel(id, &ch);
        }
        self.nav = Nav::Channel(id.clone(), ChannelId::new(""));
        vec![]
    }

    pub fn select_channel(&mut self, community: &CommunityId, channel: &ChannelId) -> Vec<Effect> {
        self.nav = Nav::Channel(community.clone(), channel.clone());
        self.last_channel.insert(community.clone(), channel.clone());
        if let Some(ch) = self.channel_mut(channel) {
            ch.unread = 0;
            ch.mentions = 0;
        }
        self.after_open(channel)
    }

    pub fn select_dm(&mut self, channel: &ChannelId) -> Vec<Effect> {
        if self.is_blocked_dm(channel) {
            self.go_home();
            return vec![];
        }
        self.nav = Nav::Dm(channel.clone());
        if let Some(d) = self.dms.iter_mut().find(|d| &d.id == channel) {
            d.unread = 0;
        }
        self.after_open(channel)
    }

    /// Where the user is: the place, and the thread open in the panel of its channel.
    fn place(&self) -> Place {
        let thread = self
            .threads
            .open
            .as_ref()
            .filter(|o| self.current_channel() == Some(&o.channel))
            .map(|o| o.id.clone());
        Place {
            nav: self.nav.clone(),
            thread,
        }
    }

    /// Run a navigation (or open or close a thread) the user asked for, and remember where
    /// they came from for Back.
    pub fn visit(&mut self, go: impl FnOnce(&mut Self) -> Vec<Effect>) -> Vec<Effect> {
        let prev = self.place();
        let fx = go(self);
        if self.place() != prev {
            if self.nav != prev.nav {
                self.recent.push(&self.nav);
                crate::prefs::save_recent_channels(&self.recent);
            }
            self.history.push(prev);
        }
        fx
    }

    pub fn can_back(&self) -> bool {
        self.history.can_back()
    }

    pub fn can_forward(&self) -> bool {
        self.history.can_forward()
    }

    /// Whether the place can still be gone to: its thread, if any, is not deleted.
    fn place_exists(&self, place: &Place) -> bool {
        if let (Nav::Channel(_, c), Some(t)) = (&place.nav, &place.thread)
            && self.threads.get(c, t).is_none()
        {
            return false;
        }
        self.nav_exists(&place.nav)
    }

    /// What stands before a place's name in the quick switcher: its channel kind's glyph.
    pub fn nav_glyph(&self, nav: &Nav) -> &'static str {
        match nav {
            Nav::Dm(_) => "@",
            Nav::Channel(_, c) => self.channel(c).map_or("#", |c| c.kind.glyph()),
            Nav::Home => "#",
        }
    }

    pub fn nav_exists(&self, nav: &Nav) -> bool {
        match nav {
            Nav::Home => true,
            Nav::Dm(c) => self.dm(c).is_some() && !self.is_blocked_dm(c),
            Nav::Channel(g, c) => {
                self.communities.iter().any(|x| &x.id == g)
                    && (c.0.is_empty() || self.channel(c).is_some())
            }
        }
    }

    /// Step back in the history; `None` when there is nowhere to go.
    pub fn go_back(&mut self) -> Option<Vec<Effect>> {
        let mut h = std::mem::take(&mut self.history);
        let target = h.back(&self.place(), |n| self.place_exists(n));
        self.history = h;
        target.map(|t| self.navigate_place(&t))
    }

    /// Step forward in the history; `None` when there is nowhere to go.
    pub fn go_forward(&mut self) -> Option<Vec<Effect>> {
        let mut h = std::mem::take(&mut self.history);
        let target = h.forward(&self.place(), |n| self.place_exists(n));
        self.history = h;
        target.map(|t| self.navigate_place(&t))
    }

    /// Go to a place of the history, reopening the thread that was open there.
    fn navigate_place(&mut self, target: &Place) -> Vec<Effect> {
        let mut fx = self.navigate(&target.nav);
        match (&target.nav, &target.thread) {
            (Nav::Channel(_, c), Some(t)) => {
                self.threads.open(c, t);
                fx.push(Effect::OpenThread(c.clone(), t.clone()));
            }
            _ => self.threads.close(),
        }
        fx
    }

    pub fn navigate(&mut self, target: &Nav) -> Vec<Effect> {
        match target {
            Nav::Home => {
                self.go_home();
                vec![]
            }
            Nav::Dm(c) => self.select_dm(c),
            Nav::Channel(g, c) => self.select_channel(g, c),
        }
    }

    fn after_open(&mut self, channel: &ChannelId) -> Vec<Effect> {
        self.forget_shown();
        let tl = self.timelines.entry(channel.clone()).or_default();
        let mut fx = vec![];
        if tl.loaded {
            if let Some(last) = tl
                .messages
                .iter()
                .rev()
                .find(|m| m.delivery != Delivery::Sending)
            {
                fx.push(Effect::MarkRead {
                    channel: channel.clone(),
                    up_to: last.id.clone(),
                });
            }
        } else {
            fx.push(Effect::LoadMessages {
                channel: channel.clone(),
                before: None,
            });
        }
        // Nothing is shared while a DM is a draft or a request (harmony-chat §3.3.1).
        let request = self
            .dm(channel)
            .is_some_and(|d| d.status != crate::backend::DmStatus::Open);
        if !request {
            fx.push(Effect::LoadReceipts {
                channel: channel.clone(),
            });
            fx.push(Effect::LoadPins(channel.clone()));
            fx.push(Effect::LoadHeld(channel.clone()));
            if self.dm(channel).is_some() {
                fx.push(Effect::LoadPeople(channel.clone()));
            }
        }
        if self.dm(channel).is_some() {
            // Read from this device: nothing is shared by it.
            fx.push(Effect::LoadRequestTexts(channel.clone()));
        }
        if self.channel(channel).is_some() {
            fx.push(Effect::LoadThreads(channel.clone()));
        }
        fx
    }

    pub fn toggle_category(&mut self, id: &CategoryId) {
        if !self.collapsed.remove(id) {
            self.collapsed.insert(id.clone());
        }
    }

    /// Opens the menu of a channel or category, or closes it if it is open already.
    pub fn toggle_channel_menu(&mut self, target: crate::chanlayout::MenuTarget) {
        if self.channel_menu.as_ref() == Some(&target) {
            self.channel_menu = None;
        } else {
            self.channel_menu = Some(target);
        }
    }

    /// The voice channels in a new order, shown before the host answers.
    pub fn set_voice(&mut self, id: &CommunityId, voice: Vec<Channel>) {
        if let Some(detail) = self.details.get_mut(id) {
            detail.voice = voice;
        }
    }

    /// Shows a new arrangement of a community's channels (before the host confirms it).
    pub fn set_categories(&mut self, id: &CommunityId, categories: Vec<Category>) {
        let Some(detail) = self.details.get_mut(id) else {
            return;
        };
        detail.categories = categories;
        let gone = match &self.channel_menu {
            Some(
                crate::chanlayout::MenuTarget::Channel(c)
                | crate::chanlayout::MenuTarget::Pinned(c),
            ) => {
                self.channel(c).is_none()
                    && !self
                        .details
                        .values()
                        .any(|d| d.voice.iter().any(|v| &v.id == c))
            }
            Some(crate::chanlayout::MenuTarget::Dm(c)) => self.dm(c).is_none(),
            Some(crate::chanlayout::MenuTarget::Category(k)) => !self
                .details
                .values()
                .any(|d| d.categories.iter().any(|c| &c.id == k)),
            None => false,
        };
        if gone {
            self.channel_menu = None;
        }
    }

    /// If the channel that is open was deleted, opens another one of the community.
    pub fn reselect_if_gone(&mut self, id: &CommunityId) -> Option<Vec<Effect>> {
        match &self.nav {
            Nav::Channel(g, c)
                if g == id
                    && self.channel(c).is_none()
                    // Nothing was open while the community was not loaded.
                    && (!c.0.is_empty()
                        || self
                            .detail(id)
                            .is_some_and(|d| d.categories.iter().any(|x| !x.channels.is_empty()))) =>
            {
                Some(self.select_community(id))
            }
            _ => None,
        }
    }

    pub fn is_collapsed(&self, id: &CategoryId) -> bool {
        self.collapsed.contains(id)
    }

    // -- history --

    pub fn on_page(&mut self, channel: &ChannelId, page: MessagePage, older: bool) -> Vec<Effect> {
        let tl = self.timelines.entry(channel.clone()).or_default();
        if older {
            tl.apply_older(page);
            return vec![];
        }
        tl.apply_initial(page);
        if self.is_viewing(channel) {
            if let Some(last) = self.timelines[channel].messages.last() {
                return vec![Effect::MarkRead {
                    channel: channel.clone(),
                    up_to: last.id.clone(),
                }];
            }
        }
        vec![]
    }

    /// A jump to message `id`: highlights and locates it if loaded, else asks for its page.
    pub fn jump_to(&mut self, channel: &ChannelId, id: &MessageId, now: Millis) -> Jump {
        match self.timelines.get_mut(channel).map(|t| t.mark(id, now)) {
            Some(true) => Jump::Show,
            _ => Jump::Load,
        }
    }

    /// The page around `id` arrived. `false` if it is not in it (deleted or unreachable).
    pub fn on_around(
        &mut self,
        channel: &ChannelId,
        id: &MessageId,
        page: AroundPage,
        now: Millis,
    ) -> bool {
        self.timelines
            .entry(channel.clone())
            .or_default()
            .apply_around(id, page, now)
    }

    /// The latest page replaces a window that came from a jump.
    pub fn apply_latest(&mut self, channel: &ChannelId, page: MessagePage) -> Vec<Effect> {
        if let Some(t) = self.timelines.get_mut(channel) {
            t.messages.clear();
            t.has_newer = false;
            t.highlight = None;
        }
        self.on_page(channel, page, false)
    }

    /// Called when the user scrolls near the top of the current timeline.
    pub fn request_older(&mut self, channel: &ChannelId) -> Vec<Effect> {
        self.timelines
            .get_mut(channel)
            .and_then(Timeline::begin_load_older)
            .map(|before| Effect::LoadMessages {
                channel: channel.clone(),
                before: Some(before),
            })
            .into_iter()
            .collect()
    }

    pub fn older_failed(&mut self, channel: &ChannelId) {
        if let Some(t) = self.timelines.get_mut(channel) {
            t.older_failed();
        }
    }

    // -- sending --

    /// Adds an optimistic message to the current channel and returns what to send.
    pub fn send(
        &mut self,
        text: &str,
        reply_to: Option<MessageId>,
        attachments: Vec<Attachment>,
        now: Millis,
    ) -> Option<OutgoingMessage> {
        let channel = self.current_channel()?.clone();
        self.send_in(&channel, text, reply_to, attachments, now)
    }

    /// The same for a message in any channel shown (the extra chat lanes write in theirs).
    pub fn send_in(
        &mut self,
        channel: &ChannelId,
        text: &str,
        reply_to: Option<MessageId>,
        attachments: Vec<Attachment>,
        now: Millis,
    ) -> Option<OutgoingMessage> {
        let channel = channel.clone();
        let nav = self.nav_of(&channel);
        let resolved = self.resolve_mentions_in(&nav, text.trim());
        let command = if attachments.is_empty() {
            self.parse_command_in(&nav, text)
        } else {
            None
        };
        let content = match &command {
            Some(c) => c.text(),
            None => self.expand_shortcodes_in(&nav, &resolved.text),
        };
        if content.is_empty() && attachments.is_empty() {
            return None;
        }
        self.channel_picks
            .retain(|p| p.nav != nav || p.field != Field::Draft);
        let client_id = local_id();
        let reply_ref = reply_to.as_ref().and_then(|id| {
            let m = self.timelines.get(&channel)?.get(id)?;
            Some(ReplyRef {
                id: id.clone(),
                author: m.author.clone(),
                snippet: self.snippet_of(m),
                webhook: m.webhook.is_some(),
            })
        });
        let local = Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id: client_id.clone(),
            channel: channel.clone(),
            author: self.me.id.clone(),
            content: content.clone(),
            timestamp: now,
            edited: false,
            reply_to: reply_ref,
            reactions: vec![],
            attachments: attachments.clone(),
            delivery: Delivery::Sending,
            device: None,
            sticker: None,
            thread: None,
            webhook: None,
            command: command.clone(),
        };
        self.timelines
            .entry(channel.clone())
            .or_default()
            .push_pending(local);
        Some(OutgoingMessage {
            channel,
            client_id,
            content,
            reply_to,
            attachments,
            mentions: resolved.users,
            roles: resolved.roles,
            everyone: resolved.everyone,
            command,
        })
    }

    /// The message for the open thread of `channel`: mentions and a command resolved as in
    /// `send`. None when there is nothing to send.
    pub fn thread_message(
        &self,
        channel: &ChannelId,
        text: &str,
        attachments: Vec<Attachment>,
    ) -> Option<OutgoingMessage> {
        let resolved = self.resolve_field(&self.nav_of(channel), Field::Thread, text.trim());
        let command = if attachments.is_empty() {
            self.parse_command(text)
        } else {
            None
        };
        let content = match &command {
            Some(c) => c.text(),
            None => self.expand_shortcodes_in(&self.nav_of(channel), &resolved.text),
        };
        if content.is_empty() && attachments.is_empty() {
            return None;
        }
        Some(OutgoingMessage {
            channel: channel.clone(),
            client_id: local_id(),
            content,
            reply_to: None,
            attachments,
            mentions: resolved.users,
            roles: resolved.roles,
            everyone: resolved.everyone,
            command,
        })
    }

    pub fn send_result(
        &mut self,
        channel: &ChannelId,
        client_id: &MessageId,
        result: Result<Message, BackendError>,
    ) -> Vec<Effect> {
        let tl = self.timelines.entry(channel.clone()).or_default();
        match result {
            Ok(sent) => {
                let id = sent.id.clone();
                tl.reconcile(client_id, sent);
                if self.is_viewing(channel) {
                    return vec![Effect::MarkRead {
                        channel: channel.clone(),
                        up_to: id,
                    }];
                }
            }
            Err(e) => tl.mark_failed(client_id, e.0),
        }
        vec![]
    }

    /// Whether a message is on its way or did not go out; a restart would lose it.
    pub fn has_unsent(&self) -> bool {
        self.timelines.values().any(Timeline::has_unsent)
    }

    /// Takes a message that was not sent out of the channel, for the user to change it. Not one
    /// with files or a sticker: it stays to be tried again.
    pub fn take_back(&mut self, channel: &ChannelId, client_id: &MessageId) -> Option<Message> {
        let messages = &mut self.timelines.get_mut(channel)?.messages;
        let at = messages.iter().position(|m| {
            &m.id == client_id
                && matches!(m.delivery, Delivery::Failed(_))
                && m.attachments.is_empty()
                && m.sticker.is_none()
        })?;
        Some(messages.remove(at))
    }

    /// The texts of the messages that are not sent, oldest first.
    pub fn unsent(&self) -> Vec<String> {
        let mut unsent: Vec<&Message> = self
            .timelines
            .values()
            .flat_map(|t| t.messages.iter())
            .chain(self.threads.open.iter().flat_map(|o| o.messages.iter()))
            .filter(|m| matches!(m.delivery, Delivery::Sending | Delivery::Failed(_)))
            .filter(|m| !m.content.is_empty())
            .collect();
        unsent.sort_by_key(|m| m.timestamp);
        unsent.into_iter().map(|m| m.content.clone()).collect()
    }

    /// The outgoing message for a failed local copy, flipping it back to "sending".
    pub fn retry(&mut self, channel: &ChannelId, client_id: &MessageId) -> Option<OutgoingMessage> {
        let tl = self.timelines.get_mut(channel)?;
        let m = tl.get(client_id)?.clone();
        if m.sticker.is_some() {
            return None;
        }
        tl.restart_send(client_id);
        let (mentions, roles, everyone) = richtext::mentions_in(&m.content);
        Some(OutgoingMessage {
            channel: channel.clone(),
            client_id: client_id.clone(),
            content: m.content,
            reply_to: m.reply_to.map(|r| r.id),
            attachments: m.attachments,
            mentions,
            roles,
            everyone,
            command: m.command,
        })
    }

    pub fn edit_local(&mut self, channel: &ChannelId, id: &MessageId, content: String) {
        self.threads.edit(id, &content);
        if let Some(t) = self.timelines.get_mut(channel) {
            t.edit(id, content);
        }
    }

    fn set_pictures(&mut self, channel: &ChannelId, id: &MessageId, pictures: Vec<Expression>) {
        self.threads.set_pictures(id, &pictures);
        if let Some(m) = (self.timelines.get_mut(channel))
            .and_then(|t| t.messages.iter_mut().find(|m| &m.id == id))
        {
            m.emoji_pictures = pictures;
        }
    }

    /// What to say about the device of a message. A mark may have come before the page or the pin
    /// that shows the message, so the views ask for it here.
    pub fn device_mark(&self, m: &Message) -> Option<DeviceMark> {
        let told = self.marks.get(&(m.channel.clone(), m.id.clone())).copied();
        if m.device == Some(DeviceMark::Unapproved) {
            m.device
        } else {
            told.or(m.device)
        }
    }

    /// What a message says about its device changes.
    fn check_local(&mut self, channel: &ChannelId, id: &MessageId, device: Option<DeviceMark>) {
        let key = (channel.clone(), id.clone());
        self.marks.remove(&key);
        self.mark_order.retain(|k| *k != key);
        if let Some(device) = device {
            self.marks.insert(key.clone(), device);
            self.mark_order.push_back(key);
        }
        // The oldest goes: by now its message is shown with it.
        if self.marks.len() > MAX_MARKS
            && let Some(oldest) = self.mark_order.pop_front()
        {
            self.marks.remove(&oldest);
        }
        self.threads.mark_device(id, device);
        if let Some(t) = self.timelines.get_mut(channel) {
            t.mark_device(id, device);
        }
        if let Some(pins) = self.pins.get_mut(channel) {
            for p in pins.iter_mut().filter(|p| &p.message.id == id) {
                p.message.device = device;
            }
        }
    }

    /// The channel a message belongs to: the open thread's, else the one looked at.
    pub fn channel_of_message(&self, id: &MessageId) -> Option<ChannelId> {
        if self.threads.message(id).is_some() {
            return self.threads.open.as_ref().map(|o| o.channel.clone());
        }
        // A message of an extra lane's channel is found by its timeline.
        self.timelines
            .iter()
            .find(|(_, t)| t.get(id).is_some())
            .map(|(c, _)| c.clone())
            .or_else(|| self.current_channel().cloned())
    }

    pub fn delete_local(&mut self, channel: &ChannelId, id: &MessageId) {
        self.threads.delete_message(id);
        if let Some(t) = self.timelines.get_mut(channel) {
            t.delete(id);
        }
        if let Some(p) = self.pins.get_mut(channel) {
            p.retain(|p| &p.message.id != id);
        }
    }

    /// Optimistically toggles our reaction; returns the new state for the backend call.
    pub fn toggle_reaction(
        &mut self,
        channel: &ChannelId,
        id: &MessageId,
        emoji: &str,
    ) -> Option<Toggled> {
        let me = self.me.id.clone();
        if let Some(added) = self.threads.toggle_reaction(id, emoji, &me) {
            return Some(added);
        }
        self.timelines
            .get_mut(channel)?
            .toggle_reaction(id, emoji, &me)
    }

    /// Takes back what [`Chat::toggle_reaction`] did.
    pub fn undo_reaction(&mut self, channel: &ChannelId, id: &MessageId, done: &Toggled) {
        let me = self.me.id.clone();
        let (emoji, tag, added) = (&done.emoji, done.tag.as_deref(), !done.added);
        if let Some(t) = self.timelines.get_mut(channel) {
            t.apply_tagged(id, emoji, tag, &done.pictures, &me, added, &me);
        }
        (self.threads).apply_tagged(id, emoji, tag, &done.pictures, &me, added, &me);
    }

    // -- read receipts --

    /// What the host said about `channel` on open.
    pub fn set_receipts(&mut self, channel: &ChannelId, list: Vec<ReadReceipt>) {
        self.receipts.set(channel, list);
    }

    pub fn set_thread_receipts(
        &mut self,
        thread: &crate::backend::ThreadId,
        list: Vec<ReadReceipt>,
    ) {
        self.receipts.set_thread(thread, list);
    }

    /// The people to draw under each message of the open thread.
    pub fn thread_readers_under(&self) -> HashMap<MessageId, Vec<Reader>> {
        self.threads.open.as_ref().map_or_else(HashMap::new, |o| {
            self.receipts.under_thread(&o.id, &o.messages, &self.me.id)
        })
    }

    pub fn set_receipt_settings(&mut self, s: ReceiptSettings) {
        self.receipts.set_settings(s);
    }

    /// The DM's own choice about sharing, if it has one.
    pub fn receipt_choice(&self, channel: &ChannelId) -> Option<bool> {
        self.receipts.choice(channel)
    }

    pub fn sends_receipts_in(&self, channel: &ChannelId) -> bool {
        self.receipts.sends_in(channel)
    }

    /// The people to draw under each message of the open timeline of `channel`.
    pub fn readers_under(&self, channel: &ChannelId) -> HashMap<MessageId, Vec<Reader>> {
        if self
            .dm(channel)
            .is_some_and(|d| d.status != crate::backend::DmStatus::Open)
        {
            return HashMap::new();
        }
        self.timelines.get(channel).map_or_else(HashMap::new, |t| {
            self.receipts.under(channel, &t.messages, &self.me.id)
        })
    }

    // -- typing --

    pub fn should_send_typing(&mut self, now: Millis) -> bool {
        if self
            .last_typing_sent
            .is_some_and(|t| now - t < TYPING_SEND_INTERVAL_MS)
        {
            return false;
        }
        self.last_typing_sent = Some(now);
        true
    }

    pub fn typing_names(&self, channel: &ChannelId, now: Millis) -> Vec<String> {
        let mut who: Vec<(&UserId, Millis)> = self
            .typing
            .seen
            .iter()
            .filter(|((c, u), at)| {
                c == channel
                    && now - **at < TYPING_TTL_MS
                    && *u != self.me.id
                    && !self.is_blocked(u)
            })
            .map(|((_, u), at)| (u, *at))
            .collect();
        who.sort_by_key(|(_, at)| *at);
        let nav = self.nav_of(channel);
        who.into_iter()
            .map(|(u, _)| self.user_name_in(&nav, u))
            .collect()
    }

    /// Drops expired typing entries.
    pub fn prune_typing(&mut self, now: Millis) {
        self.typing.seen.retain(|_, at| now - *at < TYPING_TTL_MS);
    }

    // -- events --

    /// A message of a DM with kept request texts may be one of theirs: they are read again.
    fn request_texts_again(&self, channel: &ChannelId) -> Option<Effect> {
        (self.request_texts.get(channel))
            .is_some_and(|t| !t.is_empty())
            .then(|| Effect::LoadRequestTexts(channel.clone()))
    }

    pub fn on_event(&mut self, event: Event, now: Millis) -> Vec<Effect> {
        match event {
            Event::ReadElsewhere {
                channel,
                up_to,
                mentions,
                newest,
            } => {
                if let Some(up_to) = up_to {
                    self.read_elsewhere(channel, up_to, mentions, newest.as_ref());
                }
                vec![]
            }
            Event::MessageNew(m) => {
                let again = self.request_texts_again(&m.channel);
                let mut fx = self.incoming(m);
                fx.extend(again);
                fx
            }
            Event::MessageEcho { channel, client_id } => {
                if let Some(t) = self.timelines.get_mut(&channel) {
                    t.messages
                        .retain(|m| m.id != client_id || m.delivery == Delivery::Sent);
                }
                vec![]
            }
            Event::MessageReplaced(m) => {
                let again = self.request_texts_again(&m.channel);
                if let Some(t) = self.timelines.get_mut(&m.channel) {
                    t.replace(m);
                }
                again.into_iter().collect()
            }
            Event::MessageEdited {
                channel,
                id,
                author,
                content,
                device,
                pictures,
            } => {
                let shown = (self.timelines.get(&channel).and_then(|t| t.get(&id)))
                    .or_else(|| self.threads.message(&id));
                if shown.is_none_or(|m| m.author == author) {
                    let before = shown.and_then(|m| m.device);
                    self.edit_local(&channel, &id, content);
                    self.set_pictures(&channel, &id, pictures);
                    if device.is_some() && before != Some(DeviceMark::Unapproved) {
                        self.check_local(&channel, &id, device);
                    }
                }
                vec![]
            }
            Event::MessageChecked {
                channel,
                id,
                device,
            } => {
                self.check_local(&channel, &id, device);
                vec![]
            }
            Event::MessageDeleted { channel, id } => {
                self.delete_local(&channel, &id);
                vec![]
            }
            Event::Reaction {
                channel,
                id,
                emoji,
                tag,
                pictures,
                user,
                added,
            } => {
                let tag = tag.as_deref();
                if let Some(t) = self.timelines.get_mut(&channel) {
                    t.apply_tagged(&id, &emoji, tag, &pictures, &user, added, &self.me.id);
                }
                self.threads
                    .apply_tagged(&id, &emoji, tag, &pictures, &user, added, &self.me.id);
                vec![]
            }
            Event::Typing { channel, user } => {
                self.typing.seen.insert((channel, user), now);
                vec![]
            }
            Event::ReadReceipt {
                channel,
                user,
                up_to,
                at,
            } => {
                self.receipts.apply(&channel, user, up_to, at);
                vec![]
            }
            Event::ThreadReadReceipt {
                thread,
                user,
                up_to,
            } => {
                self.receipts.apply_thread(&thread, user, up_to);
                vec![]
            }
            Event::PresenceChanged { user, presence } => {
                if let Some(u) = self.users.get_mut(&user) {
                    u.presence = presence;
                }
                if user == self.me.id {
                    self.me.presence = presence;
                }
                vec![]
            }
            Event::StatusChanged { user, status } => {
                if let Some(u) = self.users.get_mut(&user) {
                    u.status = status.clone();
                }
                if user == self.me.id {
                    self.me.status = status;
                }
                vec![]
            }
            Event::DeliveryChanged {
                channel,
                id,
                delivery,
            } => {
                if let Some(t) = self.timelines.get_mut(&channel) {
                    t.set_delivery(&id, delivery);
                }
                vec![]
            }
            Event::CommunityChanged(id) => vec![Effect::LoadCommunity(id)],
            Event::CommunityRemoved { community, .. }
            | Event::CommunityDeleted { community, .. } => self.remove_community(&community),
            Event::RailChanged(layout) => {
                self.set_rail_layout(layout);
                vec![]
            }
            Event::PinnedChannelsChanged(pins) => {
                self.set_pinned_channels(pins);
                vec![]
            }
            Event::NotificationSettingsUpdated(change) => {
                self.notif.apply(&change);
                vec![]
            }
            Event::NameChanged { user, name } => {
                self.set_name(&user, &name);
                vec![]
            }
            Event::AvatarChanged { user, avatar } => {
                self.set_avatar(&user, avatar);
                vec![]
            }
            Event::HostStatus { host, mode } => {
                if mode == HostMode::Normal {
                    self.host_modes.remove(&host);
                } else {
                    self.host_modes.insert(host, mode);
                }
                vec![]
            }
            Event::PeopleChanged(channel) => vec![Effect::LoadPeople(channel)],
            Event::PinsChanged(channel) => vec![Effect::LoadPins(channel)],
            Event::WebhookUpdated(hook) => {
                if let Some(d) = self.details.get_mut(&hook.community) {
                    d.integrations.upsert_webhook(hook);
                }
                vec![]
            }
            Event::WebhookDeleted { community, id } => {
                if let Some(d) = self.details.get_mut(&community) {
                    d.integrations.remove_webhook(&id);
                }
                vec![]
            }
            Event::CommandsUpdated {
                community,
                bot,
                commands,
            } => {
                if let Some(d) = self.details.get_mut(&community) {
                    d.integrations.set_bot_commands(&bot, commands);
                }
                vec![]
            }
            Event::ThreadChanged(info) => {
                self.threads.upsert_event(info);
                vec![]
            }
            Event::ThreadRemoved { channel, thread } => {
                self.threads.remove(&channel, &thread);
                vec![]
            }
            Event::ThreadRead {
                thread,
                last_read,
                mention_count,
                ..
            } => {
                self.threads.set_read(&thread, last_read, mention_count);
                vec![]
            }
            Event::Resync(host) => self.resync(host.as_deref()),
            Event::HostUnavailable(host) => {
                self.down.insert(host);
                vec![Effect::ListCommunities]
            }
            Event::HostAvailable(host) => {
                self.down.remove(&host);
                vec![Effect::ListCommunities]
            }
            Event::CommunitiesChanged => vec![Effect::ListCommunities],
            Event::DmsChanged | Event::DmRequestsChanged => vec![Effect::LoadDms],
            // Handled by the shell: they are not chat state.
            // `OwnProfile`: the app's own part keeps it (`own_profile`).
            Event::OwnProfile(_)
            | Event::Notice(_)
            | Event::Refused { .. }
            | Event::ReadersChanged
            | Event::SessionEnded(_)
            | Event::SignedOut(_)
            | Event::SignOutsPending(_)
            | Event::BackupChanged(_)
            | Event::NewSignIn(_)
            | Event::SignInApproved(_)
            | Event::OwnVerificationCode(_)
            | Event::ReportsChanged(_)
            | Event::VoiceChanged
            | Event::ApprovalChanged(_) => vec![],
        }
    }

    /// Calm one-line notes about hosts that limit this account because its home server cannot be
    /// reached (core §11), and about messages that cannot be verified yet (§11.4). Empty when
    /// everything is normal.
    pub fn status_notes(&self) -> Vec<String> {
        let mut notes: Vec<String> = self
            .current_community()
            .and_then(|g| self.unavailable_note(g))
            .into_iter()
            .collect();
        for (host, mode) in &self.host_modes {
            notes.push(match mode {
                HostMode::Normal => continue,
                HostMode::Restricted => format!(
                    "{host} is read-only right now, because your server can't be reached from there."
                ),
                HostMode::Availability => format!(
                    "Your server can't be reached. Messages you send on {host} show as unverified until it is back."
                ),
                HostMode::Baseline => format!(
                    "{host} can't confirm your session right now. You can still move your messages."
                ),
            });
        }
        let unverified = self
            .current_channel()
            .and_then(|c| self.timelines.get(c))
            .is_some_and(|t| {
                t.messages
                    .iter()
                    .any(|m| m.delivery == Delivery::Unverified)
            });
        if unverified {
            notes.push("Can't verify some messages yet. They are checked automatically once the sender's server is back.".to_owned());
        }
        notes
    }

    /// The server that keeps a community, if it is not the home server.
    pub fn community_host(&self, id: &CommunityId) -> Option<&str> {
        let host = &self.communities.iter().find(|c| &c.id == id)?.host;
        (!host.is_empty() && host != host_of(&self.me.handle)).then_some(host)
    }

    /// The servers that do not answer, as the backend has them.
    pub fn set_down(&mut self, hosts: Vec<String>) {
        self.down = hosts.into_iter().collect();
    }

    /// The server of a community that does not answer now.
    pub fn unavailable(&self, id: &CommunityId) -> Option<&str> {
        self.community_host(id).filter(|h| self.down.contains(*h))
    }

    /// What to say about a community whose server does not answer.
    pub fn unavailable_note(&self, id: &CommunityId) -> Option<String> {
        self.unavailable(id).map(|host| {
            format!("The server {host} is not answering. This community comes back by itself.")
        })
    }

    /// Takes over a new list of communities. Those of a server that does not answer stay as
    /// they were, in their place in the rail. Says whether the open one is gone.
    pub fn take_communities(&mut self, list: Vec<Community>) -> (Option<String>, Vec<Effect>) {
        let listed = |id: &CommunityId| list.iter().any(|c| &c.id == id);
        let (kept, gone): (Vec<Community>, Vec<Community>) = self
            .communities
            .iter()
            .filter(|c| !listed(&c.id))
            .cloned()
            .partition(|c| self.unavailable(&c.id).is_some());
        let open = self.current_community().cloned();
        let closed = gone
            .iter()
            .find(|c| open.as_ref().is_some_and(|o| o == &c.id))
            .map(|c| c.name.clone());
        let gone: Vec<CommunityId> = gone.into_iter().map(|c| c.id).collect();
        let new: Vec<CommunityId> = list
            .iter()
            .map(|c| c.id.clone())
            .filter(|id| !self.communities.iter().any(|c| &c.id == id))
            .collect();
        let mut list = list;
        list.extend(kept);
        self.set_communities(list);
        // One that appeared with the list (joined elsewhere) is not loaded yet.
        let mut fx: Vec<Effect> = new
            .into_iter()
            .filter(|id| self.detail(id).is_none() && self.unavailable(id).is_none())
            .map(Effect::LoadCommunity)
            .collect();
        for id in gone {
            fx.extend(self.remove_community(&id));
        }
        (closed, fx)
    }

    /// Whether the conversation `channel` belongs to the server `host` (`None`: the home
    /// server). A conversation belongs to the servers of the people in it too.
    fn belongs_to(&self, channel: &ChannelId, host: Option<&str>) -> bool {
        if let Some(dm) = self.dm(channel) {
            return host.is_none_or(|h| dm.participants.iter().any(|u| host_of(&u.handle) == h));
        }
        let community = self.details.iter().find_map(|(g, d)| {
            d.categories
                .iter()
                .flat_map(|c| c.channels.iter())
                .chain(d.voice.iter())
                .any(|c| &c.id == channel)
                .then_some(g)
        });
        community.and_then(|g| self.community_host(g)) == host
    }

    /// After a reconnect to `host` (`None`: the home server): list again the open channel and
    /// every channel of that server already loaded, and their threads.
    pub fn resync(&mut self, host: Option<&str>) -> Vec<Effect> {
        let host = host.filter(|h| *h != host_of(&self.me.handle));
        let wanted: HashSet<ChannelId> = self
            .timelines
            .keys()
            .chain(self.threads.listed_channels())
            .chain(self.threads.open.iter().map(|o| &o.channel))
            .filter(|c| self.belongs_to(c, host))
            .cloned()
            .collect();
        let mut fx = self.resync_where(|c| wanted.contains(c), host.is_none());
        // Communities of other servers may have been joined meanwhile.
        if host.is_none() {
            fx.push(Effect::ListCommunities);
        }
        fx
    }

    /// The same for every server: after keys were restored, say.
    pub fn resync_all(&mut self) -> Vec<Effect> {
        self.resync_where(|_| true, true)
    }

    fn resync_where(&mut self, wanted: impl Fn(&ChannelId) -> bool, settings: bool) -> Vec<Effect> {
        let mut channels: Vec<ChannelId> = self
            .timelines
            .iter()
            .filter(|(c, t)| t.loaded && wanted(c))
            .map(|(c, _)| c.clone())
            .collect();
        channels.sort();
        // The open one first, then those in extra lanes; neither is ever unloaded, since
        // nothing would load it again while it stays on screen.
        channels.sort_by_key(|c| (self.current_channel() != Some(c), !self.is_viewing(c)));
        let viewed = channels.iter().filter(|c| self.is_viewing(c)).count();
        // The others load afresh when they are opened.
        for channel in channels.split_off(channels.len().min(viewed.max(8))) {
            if let Some(t) = self.timelines.get_mut(&channel) {
                t.unload();
            }
        }
        // Another break while a catch-up is still owed.
        for channel in &channels {
            if let Some(t) = self.timelines.get_mut(channel)
                && let Some(r) = &mut t.refresh
            {
                r.broke_again(&t.messages);
            }
        }
        let mut fx: Vec<Effect> = channels
            .into_iter()
            .filter_map(|channel| self.catch_up(channel))
            .collect();
        let mut threads: Vec<ChannelId> = self
            .threads
            .listed_channels()
            .filter(|c| wanted(c))
            .cloned()
            .collect();
        threads.sort();
        fx.extend(threads.into_iter().map(Effect::LoadThreads));
        if let Some(open) = &self.threads.open
            && wanted(&open.channel)
        {
            fx.push(Effect::ReloadThread(open.channel.clone(), open.id.clone()));
            self.threads.begin_reload();
        }
        if settings {
            fx.push(Effect::LoadNotifications);
        }
        fx
    }

    /// Asks for the newest page of a loaded conversation, unless one is under way.
    fn catch_up(&mut self, channel: ChannelId) -> Option<Effect> {
        let t = self.timelines.get_mut(&channel)?;
        match &mut t.refresh {
            Some(r) if r.in_flight => {
                r.again = true;
                return None;
            }
            Some(r) => r.in_flight = true,
            None => t.refresh = Some(Refresh::of(&t.messages)),
        }
        Some(Effect::CatchUp { channel })
    }

    /// Tries a failed catch-up again, unless the conversation is gone.
    pub fn retry_catch_up(&mut self, channel: &ChannelId) -> Option<Effect> {
        if !self.exists(channel) {
            if let Some(t) = self.timelines.get_mut(channel) {
                t.refresh = None;
            }
            return None;
        }
        self.timelines.get(channel)?.refresh.as_ref()?;
        self.catch_up(channel.clone())
    }

    /// The first page again, if the channel is in view and still without it.
    pub fn retry_page(&self, channel: &ChannelId) -> Option<Effect> {
        let loaded = self.timelines.get(channel).is_some_and(|t| t.loaded);
        (!loaded && self.is_viewing(channel) && self.exists(channel)).then(|| {
            Effect::LoadMessages {
                channel: channel.clone(),
                before: None,
            }
        })
    }

    /// Whether a community or conversation list still has `channel`.
    pub fn exists(&self, channel: &ChannelId) -> bool {
        self.dm(channel).is_some() || self.channel(channel).is_some()
    }

    /// [`Effect::CatchUp`] failed: the conversation stays out of date until it works.
    pub fn catch_up_failed(&mut self, channel: &ChannelId) {
        if let Some(r) = self
            .timelines
            .get_mut(channel)
            .and_then(|t| t.refresh.as_mut())
        {
            r.in_flight = false;
        }
    }

    /// Whether an effect must wait: nothing is marked read before the messages missed are
    /// shown.
    pub fn holds_back(&self, effect: &Effect) -> bool {
        let Effect::MarkRead { channel, .. } = effect else {
            return false;
        };
        self.timeline(channel).is_some_and(|t| t.refresh.is_some())
    }

    /// The result of [`Effect::CatchUp`].
    pub fn on_caught_up(&mut self, channel: &ChannelId, page: MessagePage) -> Vec<Effect> {
        let tl = self.timelines.entry(channel.clone()).or_default();
        tl.merge_recent(page);
        if tl.refresh.take().is_some_and(|r| r.again) {
            return self.catch_up(channel.clone()).into_iter().collect();
        }
        if self.is_viewing(channel) {
            if let Some(last) = self.timelines[channel]
                .messages
                .iter()
                .rev()
                .find(|m| m.delivery != Delivery::Sending)
            {
                return vec![Effect::MarkRead {
                    channel: channel.clone(),
                    up_to: last.id.clone(),
                }];
            }
        }
        vec![]
    }

    /// Another device of this account has read `channel` up to `up_to`: the badge goes when that
    /// is the newest message.
    fn read_elsewhere(
        &mut self,
        channel: ChannelId,
        up_to: MessageId,
        mentions: u32,
        newest: Option<&MessageId>,
    ) {
        // A late, older position changes nothing.
        if self.read_up_to.get(&channel).is_some_and(|r| r.0 > up_to.0) {
            return;
        }
        let newest = [newest, self.newest.get(&channel)]
            .into_iter()
            .flatten()
            .map(|id| &id.0)
            .max();
        let all = newest.is_none_or(|n| up_to.0 >= *n);
        if let Some(ch) = self.channel_mut(&channel) {
            // The server may count a mention that has yet to come in here, and is counted then.
            ch.mentions = ch.mentions.min(mentions);
            if all {
                ch.unread = 0;
            }
        } else if let Some(d) = self.dms.iter_mut().find(|d| d.id == channel)
            && all
        {
            d.unread = 0;
        }
        self.read_up_to.insert(channel, up_to);
    }

    fn incoming(&mut self, m: Message) -> Vec<Effect> {
        if let Some(d) = self.dms.iter_mut().find(|d| d.id == m.channel)
            && d.last_activity < m.timestamp
        {
            d.last_activity = m.timestamp;
            self.sort_dms();
        }
        // Thread messages stay out of the channel's timeline and its unread counts (§2.18.7).
        let quiet = self.by_blocked(&m);
        if m.thread.is_some() {
            return self
                .threads
                .on_message(m, &self.me.id, quiet)
                .map(|(channel, thread, up_to)| Effect::MarkThreadRead {
                    channel,
                    thread,
                    up_to,
                })
                .into_iter()
                .collect();
        }
        self.typing
            .seen
            .remove(&(m.channel.clone(), m.author.clone()));
        let channel = m.channel.clone();
        let mine = m.author == self.me.id;
        let viewing = self.is_viewing(&channel);
        let mention = !mine && self.mentions_me(&m);
        let id = m.id.clone();
        if self.newest.get(&channel).is_none_or(|n| n.0 < id.0) {
            self.newest.insert(channel.clone(), id.clone());
        }
        let read = self.read_up_to.get(&channel).is_some_and(|r| r.0 >= id.0);
        if let Some(tl) = self.timelines.get_mut(&channel) {
            if !tl.push_incoming(m) {
                return vec![];
            }
        }
        if viewing {
            return vec![Effect::MarkRead { channel, up_to: id }];
        }
        if mine || quiet || read {
            return vec![];
        }
        if let Some(ch) = self.channel_mut(&channel) {
            ch.unread += 1;
            ch.mentions += u32::from(mention);
        } else if let Some(d) = self.dms.iter_mut().find(|d| d.id == channel) {
            d.unread += 1;
        }
        vec![]
    }

    /// Whether the message mentions this account: by name, by a role of theirs, or everyone.
    pub fn mentions_me(&self, m: &Message) -> bool {
        richtext::mentions_user(&m.content, &self.me.id, &self.my_roles_in(&m.channel))
            || m.content.contains(&format!("@{}", self.me.name))
    }

    // -- writing to somebody --

    /// Neither a conversation nor a community, once the conversations were read.
    pub fn nothing_yet(&self) -> bool {
        self.dms_loaded && self.communities.is_empty() && self.listed_dms().next().is_none()
    }

    /// Who the typed address means: somebody already known, else the account at that address.
    pub fn typed_target(&self, typed: &str) -> Option<UserId> {
        let address = crate::write::parse_address(typed)?;
        let is = |u: &&User| u.handle.eq_ignore_ascii_case(&address);
        let known = std::iter::once(&self.me)
            .chain(self.users.values())
            .find(is);
        Some(known.map_or_else(|| UserId::new(address.as_str()), |u| u.id.clone()))
    }

    /// Whether this person is already known, so that there is nothing to look up.
    pub fn knows(&self, user: &UserId) -> bool {
        self.users.contains_key(user)
    }

    pub fn write_suggestions(&self, chosen: &[UserId], query: &str) -> Vec<User> {
        crate::write::suggestions(
            self.users.values(),
            &self.me.id,
            &self.blocked,
            chosen,
            query,
        )
    }

    /// What the sender of a request reads in the conversation until it is accepted.
    pub fn request_note(&self, channel: &ChannelId) -> Option<String> {
        let dm = self.dm(channel)?;
        let left = self.still_not_asked(channel);
        let names: Vec<String> = dm
            .participants
            .iter()
            .filter(|u| dm.pending.contains(&u.id) && !left.contains(&u.id))
            .map(|u| u.name.clone())
            .collect();
        crate::write::request_note(&names)
    }

    /// Who of a new group has had no request and has not come in since.
    pub fn still_not_asked(&self, channel: &ChannelId) -> Vec<UserId> {
        let pending = self.dm(channel).map(|d| &d.pending);
        self.not_asked
            .get(channel)
            .into_iter()
            .flatten()
            .filter(|u| pending.is_some_and(|p| p.contains(u)))
            .cloned()
            .collect()
    }

    pub fn not_asked_line(&self, channel: &ChannelId) -> Option<String> {
        crate::write::not_asked_line(&self.names_in(channel, &self.still_not_asked(channel)))
    }

    /// The names of people of a conversation as it names them, else their addresses.
    pub fn names_in(&self, channel: &ChannelId, users: &[UserId]) -> Vec<String> {
        let dm = self.dm(channel);
        users
            .iter()
            .map(|u| {
                dm.and_then(|d| d.participants.iter().find(|p| p.id == *u))
                    .map_or_else(|| u.0.clone(), |p| p.name.clone())
            })
            .collect()
    }

    // -- quick switcher --

    /// The recently visited channels and DMs that still exist, newest first, without the one
    /// open now.
    pub fn recent_places(&self) -> Vec<SwitcherHit> {
        let shown = self.recent.shown(|n| *n != self.nav && self.nav_exists(n));
        shown
            .into_iter()
            .filter_map(|target| {
                let (label, context) = match &target {
                    Nav::Channel(g, c) => (
                        self.channel(c)?.name.clone(),
                        self.communities.iter().find(|x| &x.id == g)?.name.clone(),
                    ),
                    Nav::Dm(c) => (self.dm(c)?.title(), "Direct message".to_owned()),
                    Nav::Home => return None,
                };
                Some(SwitcherHit {
                    label,
                    context,
                    target,
                    write: None,
                })
            })
            .collect()
    }

    /// The places the search lists, at most [`MAX_PLACES`] besides "Write to".
    pub fn switcher_results(&self, query: &str) -> Vec<SwitcherHit> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            let mut recent = self.recent_places();
            if !recent.is_empty() {
                recent.truncate(MAX_PLACES);
                return recent;
            }
        }
        let hit = |s: &str| q.is_empty() || s.to_lowercase().contains(&q);
        let mut out = vec![];
        if let Some(address) = crate::write::parse_address(query) {
            out.push(SwitcherHit {
                label: format!("Write to {address}"),
                context: String::new(),
                target: Nav::Home,
                write: Some(address),
            });
        }
        for c in &self.communities {
            let Some(d) = self.details.get(&c.id) else {
                continue;
            };
            for (cat, ch) in d
                .categories
                .iter()
                .flat_map(|k| k.channels.iter().map(move |ch| (k, ch)))
            {
                let _: &Category = cat;
                if hit(&ch.name) {
                    out.push(SwitcherHit {
                        label: ch.name.clone(),
                        context: c.name.clone(),
                        target: Nav::Channel(c.id.clone(), ch.id.clone()),
                        write: None,
                    });
                }
            }
        }
        for d in self.listed_dms() {
            let title = d.title();
            if hit(&title) {
                out.push(SwitcherHit {
                    label: title,
                    context: "Direct message".to_owned(),
                    target: Nav::Dm(d.id.clone()),
                    write: None,
                });
            }
        }
        let write = usize::from(out.first().is_some_and(|h| h.write.is_some()));
        out.truncate(MAX_PLACES + write);
        out
    }

    /// Members grouped for the member list: hoisted roles (highest first), then everyone else
    /// who is online, then offline members. Empty groups are left out.
    pub fn member_groups(&self, community: &CommunityId) -> Vec<MemberGroup> {
        let Some(d) = self.details.get(community) else {
            return vec![];
        };
        let name_of = |u: &UserId| self.user_name(u).to_lowercase();
        let sorted = |mut v: Vec<UserId>| {
            v.sort_by_key(|u| name_of(u));
            v
        };
        let online = |u: &UserId| self.presence_of(u) != Presence::Offline;
        let mut groups = vec![];
        let mut hoisted: Vec<&Role> = d.roles.iter().filter(|r| r.hoisted).collect();
        hoisted.sort_by_key(|r| std::cmp::Reverse(r.rank));
        // Each online member sits under their highest role that is shown separately.
        let group_of = |m: &Member| top_role(&d.roles, m, |r| r.hoisted).map(|r| r.id.clone());
        let mut placed: HashSet<&UserId> = HashSet::new();
        for role in hoisted {
            let here: Vec<&Member> = d
                .members
                .iter()
                .filter(|m| online(&m.user) && group_of(m).as_ref() == Some(&role.id))
                .collect();
            placed.extend(here.iter().map(|m| &m.user));
            let members: Vec<UserId> = here.iter().map(|m| m.user.clone()).collect();
            if !members.is_empty() {
                groups.push(MemberGroup {
                    title: role.name.clone(),
                    color: role.color,
                    members: sorted(members),
                });
            }
        }
        let rest = |want_online: bool| -> Vec<UserId> {
            d.members
                .iter()
                .filter(|m| !placed.contains(&m.user) && online(&m.user) == want_online)
                .map(|m| m.user.clone())
                .collect()
        };
        for (title, members) in [("Online", rest(true)), ("Offline", rest(false))] {
            if !members.is_empty() {
                groups.push(MemberGroup {
                    title: title.to_owned(),
                    color: None,
                    members: sorted(members),
                });
            }
        }
        groups
    }

    /// A member's name colour in a community: that of their highest role with a colour.
    pub fn role_color(&self, community: &CommunityId, user: &UserId) -> Option<[u8; 3]> {
        let d = self.details.get(community)?;
        let m = d.members.iter().find(|m| &m.user == user)?;
        top_role(&d.roles, m, |r| r.color.is_some()).and_then(|r| r.color)
    }

    /// The role colour of a message's author, in the community the message stands in. A
    /// conversation has no roles: the colour of the main chat's would tell who a persona is.
    pub fn author_colour(&self, m: &Message) -> Option<[u8; 3]> {
        match self.nav_of(&m.channel) {
            Nav::Channel(g, _) => self.role_color(&g, &m.author),
            _ => None,
        }
    }

    // -- custom emoji, stickers and pins (harmony-chat §2.16, §2.17) --

    /// The emoji and stickers of the community the open channel is in. DMs have none:
    /// emoji are not shared across communities in v0.2.
    pub fn current_expressions(&self) -> Option<&crate::backend::Expressions> {
        match &self.nav {
            Nav::Channel(g, _) => self.details.get(g).map(|d| &d.expressions),
            _ => None,
        }
    }

    /// A custom emoji of the open community by id.
    pub fn custom_emoji(&self, id: &str) -> Option<&CustomEmoji> {
        self.current_expressions()?
            .emoji
            .iter()
            .find(|e| e.id == id)
    }

    /// A sticker of the open community by id.
    pub fn sticker(&self, id: &str) -> Option<&Sticker> {
        self.current_expressions()?
            .stickers
            .iter()
            .find(|s| s.id == id)
    }

    /// The custom emoji of every community, which a status can have.
    pub fn all_emoji(&self) -> Vec<CustomEmoji> {
        (self.communities.iter())
            .filter_map(|c| self.details.get(&c.id))
            .flat_map(|d| d.expressions.emoji.iter().cloned())
            .collect()
    }

    /// The community the custom emoji `id` is of.
    pub fn emoji_community(&self, id: &str) -> Option<&CommunityId> {
        (self.details.iter())
            .find(|(_, d)| d.expressions.emoji.iter().any(|e| e.id == id))
            .map(|(g, _)| g)
    }

    /// Where the picture of a community emoji in a status comes from: its community if this
    /// account has the emoji there, else the server whose status named it.
    pub fn status_emoji_ref(&self, emoji: &StatusEmoji) -> Option<EmojiRef> {
        let StatusEmoji::Custom {
            community,
            id,
            host,
            ..
        } = emoji
        else {
            return None;
        };
        let g = CommunityId::new(community.clone());
        let has = |d: &CommunityDetail| d.expressions.emoji.iter().any(|e| &e.id == id);
        if self.details.get(&g).is_some_and(has) {
            return Some(EmojiRef::Community(g, id.clone()));
        }
        let known = self.communities.iter().any(|c| c.id == g);
        let scope = match host {
            Some(h) if !known => CommunityId::new(h.clone()),
            _ => g,
        };
        Some(EmojiRef::Status(scope, id.clone()))
    }

    /// The server of a status emoji's community, if it is not the home server.
    pub fn status_emoji_host(&self, emoji: &StatusEmoji) -> Option<&str> {
        match emoji {
            StatusEmoji::Custom { community, .. } => {
                self.community_host(&CommunityId::new(community.clone()))
            }
            StatusEmoji::Unicode(_) => None,
        }
    }

    /// The pictures of the emoji in the statuses of oneself and the people known.
    pub fn status_emoji_refs(&self, now: Millis) -> Vec<EmojiRef> {
        std::iter::once(&self.me)
            .chain(self.users.values())
            .filter_map(|u| u.status.custom_at(now)?.emoji.as_ref())
            .filter_map(|e| self.status_emoji_ref(e))
            .collect()
    }

    pub fn picker_stickers(&self) -> &[Sticker] {
        self.current_expressions().map_or(&[], |e| &e.stickers)
    }

    /// Keeps what can be used in `channel`, as last asked.
    pub fn set_usable(&mut self, channel: ChannelId, groups: Vec<EmojiGroup>) {
        self.usable.insert(channel, groups);
    }

    pub fn note_asked(&mut self, channel: ChannelId) {
        self.usable_asked.insert(channel);
    }

    pub fn was_asked(&self, channel: &ChannelId) -> bool {
        self.usable_asked.contains(channel)
    }

    pub fn has_usable(&self, channel: &ChannelId) -> bool {
        self.usable.contains_key(channel)
    }

    /// The custom emoji of all communities, as offered in the conversation `nav`: those of its
    /// own community first (as they are now), then the others as last asked.
    pub fn emoji_groups(&self, nav: &Nav) -> Vec<EmojiGroup> {
        let (own, channel) = match nav {
            Nav::Channel(g, c) => (Some(g), c),
            Nav::Dm(c) => (None, c),
            Nav::Home => return vec![],
        };
        // A DM that is not started takes no pictures with its first message.
        let draft = (self.dm(channel)).is_some_and(|d| d.status == crate::backend::DmStatus::Draft);
        let mine = own.and_then(|g| self.details.get(g));
        let mut ids: HashSet<&str> = HashSet::new();
        let mut out = Vec::new();
        if let (Some(g), Some(d)) = (own, mine)
            && !d.expressions.emoji.is_empty()
        {
            ids.extend(d.expressions.emoji.iter().map(|e| e.id.as_str()));
            out.push(EmojiGroup {
                community: g.clone(),
                name: d.community.name.clone(),
                own: true,
                sendable: true,
                emoji: d.expressions.emoji.clone(),
            });
        }
        for group in self.usable.get(channel).into_iter().flatten() {
            if group.own || Some(&group.community) == own {
                continue;
            }
            let emoji: Vec<_> = (group.emoji.iter())
                .filter(|e| !ids.contains(e.id.as_str()))
                .cloned()
                .collect();
            if !emoji.is_empty() {
                out.push(EmojiGroup {
                    sendable: group.sendable && !draft,
                    emoji,
                    ..group.clone()
                });
            }
        }
        out
    }

    /// The custom emoji that can be used in `nav`, its own community's first.
    pub fn sendable_emoji(&self, nav: &Nav) -> Vec<CustomEmoji> {
        self.emoji_groups(nav)
            .into_iter()
            .filter(|g| g.sendable)
            .flat_map(|g| g.emoji)
            .collect()
    }

    /// Turns `:name:` of the emoji usable in `nav` into `<:name:id>` (what is sent). Anything
    /// else, including a token already there, stays as it is.
    pub fn expand_shortcodes_in(&self, nav: &Nav, text: &str) -> String {
        if !text.contains(':') {
            return text.to_owned();
        }
        crate::expressions::expand_shortcodes(text, &self.sendable_emoji(nav))
    }

    /// Whether `text` names an emoji that may be one of another community, and the list for
    /// `channel` was not asked for yet, or said that it could not be used (a DM that was not
    /// accepted then).
    pub fn needs_usable(&self, channel: &ChannelId, text: &str) -> bool {
        if self.usable_answered && self.has_usable(channel) {
            return false;
        }
        let nav = self.nav_of(channel);
        let text = self.expand_shortcodes_in(&nav, text);
        if !crate::expressions::has_shortcode(&text) {
            return false;
        }
        !self.has_usable(channel)
            || (self.emoji_groups(&nav).iter())
                .filter(|g| !g.sendable)
                .flat_map(|g| &g.emoji)
                .any(|e| text.contains(&format!(":{}:", e.name)))
    }

    /// Where the picture of the emoji `id` in a message or reaction of `nav` comes from: its
    /// community, else what came with it, never another community. `mine`: not confirmed by the
    /// server yet, or one of this account's own choices, so any of its communities will do.
    /// `None`: it shows as `:name:`.
    pub fn emoji_ref(
        &self,
        nav: &Nav,
        id: &str,
        pictures: &[Picture],
        mine: bool,
    ) -> Option<EmojiRef> {
        let has = |d: &CommunityDetail| d.expressions.emoji.iter().any(|e| e.id == id);
        let (own, channel) = match nav {
            Nav::Channel(g, c) => (Some(g), c),
            Nav::Dm(c) => (None, c),
            Nav::Home => return None,
        };
        if let Some(g) = own
            && self.details.get(g).is_some_and(has)
        {
            return Some(EmojiRef::Community(g.clone(), id.to_owned()));
        }
        if !pictures.is_empty() {
            let mut kept: Vec<Picture> = Vec::new();
            for p in pictures {
                // The same picture in another file is kept: one of them may be broken.
                if !kept.contains(p) {
                    kept.push(p.clone());
                }
            }
            return Some(EmojiRef::Sent {
                channel: channel.clone(),
                id: id.to_owned(),
                pictures: kept,
            });
        }
        if !mine {
            return None;
        }
        let asked = (self.usable.get(channel).into_iter().flatten())
            .find(|g| g.emoji.iter().any(|e| e.id == id))
            .map(|g| g.community.clone());
        let loaded = || {
            (self.details.iter())
                .find(|(_, d)| has(d))
                .map(|(g, _)| g.clone())
        };
        asked
            .or_else(loaded)
            .map(|g| EmojiRef::Community(g, id.to_owned()))
    }

    /// [`Chat::expand_shortcodes_in`] for the open conversation.
    #[cfg(test)]
    pub fn expand_shortcodes(&self, text: &str) -> String {
        self.expand_shortcodes_in(&self.nav, text)
    }

    /// Adds a sticker message to the open channel, waiting to be sent. `None` if the open
    /// community has no such sticker.
    pub fn send_sticker(&mut self, sticker: &str, now: Millis) -> Option<(ChannelId, MessageId)> {
        self.sticker(sticker)?;
        let channel = self.current_channel()?.clone();
        let client_id = local_id();
        let local = Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id: client_id.clone(),
            channel: channel.clone(),
            author: self.me.id.clone(),
            content: String::new(),
            timestamp: now,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            delivery: Delivery::Sending,
            device: None,
            sticker: Some(sticker.to_owned()),
            thread: None,
            webhook: None,
            command: None,
        };
        self.timelines
            .entry(channel.clone())
            .or_default()
            .push_pending(local);
        Some((channel, client_id))
    }

    /// The preview line of a message: its text, or `[sticker]`.
    pub fn snippet_of(&self, m: &Message) -> String {
        if m.sticker.is_some() && m.content.is_empty() {
            return "[sticker]".to_owned();
        }
        self.snippet_in(&self.nav_of(&m.channel), &m.content)
    }

    /// Whether this account may pin and unpin in `channel`: everybody in a DM, else with the
    /// permission.
    pub fn can_pin(&self, channel: &ChannelId) -> bool {
        if self.dm(channel).is_some() {
            return true;
        }
        self.perms_of_channel(channel).pin_messages
    }

    /// What a channel holds; DMs and unknown channels are text.
    pub fn kind_of(&self, channel: &ChannelId) -> crate::backend::ChannelKind {
        self.channel(channel)
            .map_or(crate::backend::ChannelKind::Text, |c| c.kind)
    }

    /// Whether the account may write top-level messages in the channel: announcement channels
    /// need `POST_ANNOUNCEMENTS`, forums take no top-level messages (§2.18.5, §2.18.6).
    pub fn can_post_in(&self, channel: &ChannelId) -> bool {
        use crate::backend::ChannelKind as K;
        match self.kind_of(channel) {
            K::Text => true,
            K::Announcement => self.perms_of_channel(channel).post_announcements,
            K::Forum | K::Voice => false,
        }
    }

    pub fn can_create_threads(&self, channel: &ChannelId) -> bool {
        self.dm(channel).is_none() && self.perms_of_channel(channel).create_threads
    }

    pub fn can_manage_threads(&self, channel: &ChannelId) -> bool {
        self.perms_of_channel(channel).manage_threads
    }

    /// Whether the account may write in threads of the channel.
    pub fn can_send_in_threads(&self, channel: &ChannelId) -> bool {
        self.perms_of_channel(channel).send_in_threads
    }

    pub fn set_pins(&mut self, channel: &ChannelId, pins: Vec<Pin>) {
        self.pins.insert(channel.clone(), pins);
    }

    pub fn pins(&self, channel: &ChannelId) -> &[Pin] {
        self.pins.get(channel).map_or(&[], Vec::as_slice)
    }

    pub fn is_pinned(&self, channel: &ChannelId, id: &MessageId) -> bool {
        self.pins(channel).iter().any(|p| &p.message.id == id)
    }

    /// A one-line preview of message text with the names of mentioned users.
    #[cfg(test)]
    pub fn snippet(&self, content: &str) -> String {
        self.snippet_in(&self.nav, content)
    }

    /// As [`Chat::snippet`], for the conversation `nav`.
    pub fn snippet_in(&self, nav: &Nav, content: &str) -> String {
        snippet_labelled(
            content,
            &|fid| self.user_in(nav, &UserId::new(fid)).map(|u| u.name.clone()),
            |c| {
                let name = self.channel_name(&c.0);
                format!("#{}", name.unwrap_or_else(|| "unknown".to_owned()))
            },
        )
    }

    pub fn presence_of(&self, id: &UserId) -> Presence {
        self.users.get(id).map_or(Presence::Offline, |u| u.presence)
    }
}

/// One-line preview of a message (reply references, the reply bar): the formatting is stripped
/// (chat spec §2.9.6.6), spoilers are hidden and mentions show as `@fid`.
pub fn snippet(content: &str) -> String {
    snippet_with(content, &|_| None)
}

/// Like [`snippet`], with the display names of mentioned users. Channel links stay as they are,
/// to be named where the preview is drawn ([`Chat::name_links`]).
pub fn snippet_with(content: &str, name_of: &dyn Fn(&str) -> Option<String>) -> String {
    snippet_labelled(content, name_of, |c| format!("<#{c}>"))
}

fn snippet_labelled(
    content: &str,
    name_of: &dyn Fn(&str) -> Option<String>,
    channel: impl Fn(&ChannelId) -> String,
) -> String {
    let plain = richtext::plain_labelling_channels(content, channel, |s| {
        harmony_markdown::parse(s).to_plain_text_with(name_of)
    });
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 80 {
        let mut s: String = line.chars().take(80).collect();
        // Not half a channel link, which could not be named where the preview is drawn.
        if let Some(at) = s.rfind("<#")
            && !s[at..].contains('>')
        {
            s.truncate(at);
        }
        s.push_str("...");
        s
    } else {
        line
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;

/// The member's highest role that passes `want`.
fn top_role<'a>(roles: &'a [Role], m: &Member, want: impl Fn(&Role) -> bool) -> Option<&'a Role> {
    roles
        .iter()
        .filter(|r| want(r) && m.roles.contains(&r.id))
        .max_by_key(|r| r.rank)
}
