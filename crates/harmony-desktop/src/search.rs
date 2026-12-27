// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The search: messages by their text among those loaded here, the pieces of them that are
//! shown, and going to the one picked. Nothing of it leaves the device.

use std::ops::Range;

use iced::advanced::widget::Operation;
use iced::advanced::widget::operation::{Outcome, Scrollable};
use iced::widget::{Id, operation, scrollable};
use iced::{Rectangle, Task, Vector};

use crate::app::{App, Msg, TIMELINE};
use crate::backend::{
    ChannelId, Delivery, DeviceMark, Message, MessageId, Millis, ThreadId, UserId,
};
use crate::lanes::Lane;
use crate::state::{Chat, Jump, MONTHS, civil_from_days, day_number, format_time};

/// At most this many messages are listed.
pub const MAX_HITS: usize = 50;
/// The characters shown on each side of the first match of a long text.
const PIECE_AROUND: usize = 40;
/// The ids of the search's list, of its chosen row and of the open thread's messages.
pub const LIST: &str = "search-list";
pub const CHOSEN: &str = "search-chosen";
pub const THREAD_TIMELINE: &str = "thread-timeline";

/// A message found by the search.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageHit {
    /// The channel or conversation; for a thread's message, the thread's channel.
    pub channel: ChannelId,
    pub thread: Option<ThreadId>,
    pub id: MessageId,
    pub author: String,
    /// `#channel, Community`, the thread's name or the conversation's title.
    pub place: String,
    pub when: String,
    /// The text around the first match, and where the query stands in it.
    pub piece: String,
    pub marks: Vec<Range<usize>>,
    pub device: Option<DeviceMark>,
}

/// A letter as it is compared: lowercased, which may make more than one of it.
fn fold(c: char) -> impl Iterator<Item = char> {
    c.to_lowercase().map(|l| if l == 'ς' { 'σ' } else { l })
}

/// Where `query` stands in `text`, ignoring case: byte ranges of `text`.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let wanted: Vec<char> = query.trim().chars().flat_map(fold).collect();
    let mut out: Vec<Range<usize>> = vec![];
    if wanted.is_empty() {
        return out;
    }
    // Each compared letter with the place in `text` of the letter it came from.
    let letters: Vec<(char, Range<usize>)> = text
        .char_indices()
        .flat_map(|(at, c)| fold(c).map(move |l| (l, at..at + c.len_utf8())))
        .collect();
    let mut i = 0;
    while let Some(here) = letters.get(i..i + wanted.len()) {
        let free = out.last().is_none_or(|m| m.end <= here[0].1.start);
        if free && here.iter().map(|(c, _)| c).eq(&wanted) {
            out.push(here[0].1.start..here[here.len() - 1].1.end);
            i += wanted.len();
        } else {
            i += 1;
        }
    }
    out
}

/// A long text cut around the first match, and the matches in what is left.
pub fn piece(text: &str, query: &str) -> (String, Vec<Range<usize>>) {
    let letters: Vec<char> = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let (from, to) = if letters.len() <= PIECE_AROUND * 2 {
        (0, letters.len())
    } else {
        let found = matches(text, query).into_iter().next().unwrap_or(0..0);
        let start = text[..found.start].chars().count();
        let end = text[..found.end].chars().count();
        (
            start.saturating_sub(PIECE_AROUND),
            letters.len().min(end + PIECE_AROUND),
        )
    };
    let mut cut = String::new();
    if from > 0 {
        cut.push_str("...");
    }
    cut.extend(&letters[from..to]);
    if to < letters.len() {
        cut.push_str("...");
    }
    let marks = matches(&cut, query);
    (cut, marks)
}

/// When a hit was written: the time today, else the date.
pub fn when_label(at: Millis, now: Millis, offset_min: i32) -> String {
    let day = day_number(at, offset_min);
    if day == day_number(now, offset_min) {
        return format_time(at, offset_min);
    }
    let (y, m, d) = civil_from_days(day);
    let month = &MONTHS[(m - 1) as usize][..3];
    format!("{d} {month} {y}")
}

/// Where a list has to be scrolled to for a row to be in view; `None` if it is.
pub fn keep_in_view(view_h: f32, row_top: f32, row_h: f32, offset: f32) -> Option<f32> {
    if row_top < offset {
        Some(row_top)
    } else if row_top + row_h > offset + view_h {
        Some(row_top + row_h - view_h)
    } else {
        None
    }
}

/// The id of the row of a message that was jumped to, by which its place is asked.
pub fn row_id(message: &MessageId) -> Id {
    Id::from(format!("message-{}", message.0))
}

/// Where a list that starts at its end has to be scrolled to for a row to be in the middle of
/// the view (one higher than the view: at its start), counted from that end. `top` is where the
/// row starts in the content.
fn middle_from_end(view_h: f32, content_h: f32, top: f32, row_h: f32) -> f32 {
    let max = (content_h - view_h).max(0.0);
    max - (top - ((view_h - row_h) / 2.0).max(0.0)).clamp(0.0, max)
}

/// Asks where a list and a message's row in it are, for [`middle_from_end`].
struct Reach {
    list: Id,
    row: Id,
    /// The height of the view, and the top and height of the content.
    seen_list: Option<(f32, f32, f32)>,
    seen_row: Option<Rectangle>,
}

impl Reach {
    fn new(list: Id, row: Id) -> Self {
        Reach {
            list,
            row,
            seen_list: None,
            seen_row: None,
        }
    }
}

impl Operation<f32> for Reach {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<f32>)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.row) {
            self.seen_row = Some(bounds);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        _translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.list) {
            self.seen_list = Some((bounds.height, content_bounds.y, content_bounds.height));
        }
    }

    fn finish(&self) -> Outcome<f32> {
        match (self.seen_list, self.seen_row) {
            (Some((view, top, content)), Some(row)) => {
                Outcome::Some(middle_from_end(view, content, row.y - top, row.height))
            }
            _ => Outcome::None,
        }
    }
}

/// Scrolls a timeline to the row of a message, by where it is laid out.
pub(crate) fn go_to(list: Id, message: &MessageId) -> Task<Msg> {
    iced::advanced::widget::operate(Reach::new(list.clone(), row_id(message)))
        .then(move |y| operation::scroll_to(list.clone(), scrollable::AbsoluteOffset { x: 0.0, y }))
}

/// Asks where the list and the chosen row are, to scroll the row into view.
struct InView {
    list: Option<(f32, f32, f32)>,
    row: Option<Rectangle>,
}

impl Operation<f32> for InView {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<f32>)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(CHOSEN)) {
            self.row = Some(bounds);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&Id::new(LIST)) {
            self.list = Some((bounds.height, content_bounds.y, translation.y));
        }
    }

    fn finish(&self) -> Outcome<f32> {
        match (self.list, self.row) {
            (Some((height, top, offset)), Some(row)) => {
                keep_in_view(height, row.y - top, row.height, offset)
                    .map_or(Outcome::None, Outcome::Some)
            }
            _ => Outcome::None,
        }
    }
}

/// Scrolls the search's list so that the chosen row shows.
pub(crate) fn show_chosen() -> Task<Msg> {
    iced::advanced::widget::operate(InView {
        list: None,
        row: None,
    })
    .then(|y| operation::scroll_to(LIST, scrollable::AbsoluteOffset { x: 0.0, y }))
}

impl Chat {
    /// The loaded messages with `query` in their text as it reads, newest first. Blocked
    /// people's messages, hidden conversations and messages not sent are left out.
    pub fn search_messages(&self, query: &str, now: Millis, offset_min: i32) -> Vec<MessageHit> {
        if query.trim().is_empty() {
            return vec![];
        }
        let mut loaded: Vec<(&Message, String)> = vec![];
        for c in &self.communities {
            let Some(d) = self.detail(&c.id) else {
                continue;
            };
            for ch in d.categories.iter().flat_map(|k| &k.channels) {
                if let Some(t) = self.timeline(&ch.id) {
                    let place = format!("#{}, {}", ch.name, c.name);
                    loaded.extend(t.messages.iter().map(|m| (m, place.clone())));
                }
            }
        }
        for d in self.listed_dms() {
            if let Some(t) = self.timeline(&d.id) {
                let title = d.title();
                loaded.extend(t.messages.iter().map(|m| (m, title.clone())));
            }
        }
        if let Some(open) = &self.threads.open
            && self.channel(&open.channel).is_some()
            && let Some(info) = self.threads.open_info()
        {
            loaded.extend(open.messages.iter().map(|m| (m, info.name.clone())));
        }
        loaded.retain(|(m, _)| m.delivery == Delivery::Sent && !self.by_blocked(m));
        loaded.sort_by_key(|(m, _)| std::cmp::Reverse(m.timestamp));
        loaded
            .into_iter()
            .filter_map(|(m, place)| {
                // People are named as where the message is, not as where the user is.
                let nav = self.nav_of(&m.channel);
                let name_of = |fid: &str| {
                    self.user_in(&nav, &UserId::new(fid))
                        .map(|u| u.name.clone())
                };
                let text = crate::richtext::plain_with_channels(
                    &m.content,
                    |c| self.channel_name(c),
                    |s| harmony_markdown::parse(s).to_plain_text_with(&name_of),
                );
                if matches(&text, query).is_empty() {
                    return None;
                }
                let (piece, marks) = piece(&text, query);
                Some(MessageHit {
                    channel: m.channel.clone(),
                    thread: m.thread.clone(),
                    id: m.id.clone(),
                    // A webhook chose its name itself: it must not pass for a person.
                    author: match &m.webhook {
                        Some(w) => format!("{} (webhook)", w.name),
                        None => self.user_name_in(&nav, &m.author),
                    },
                    place,
                    when: when_label(m.timestamp, now, offset_min),
                    piece,
                    marks,
                    device: self.device_mark(m),
                })
            })
            .take(MAX_HITS)
            .collect()
    }
}

impl App {
    /// Lists the messages for what is typed; done when it changes, not on every redraw.
    pub(crate) fn find_messages(&mut self, query: &str) {
        let (now, offset) = (self.now, self.tz_offset_min);
        self.search_hits = self
            .chat
            .as_ref()
            .map_or_else(Vec::new, |c| c.search_messages(query, now, offset));
    }

    /// Opens the chat or thread of the message picked in the search and goes to it.
    pub(crate) fn pick_hit(&mut self, index: usize) -> Task<Msg> {
        let Some(hit) = self.search_hits.get(index).cloned() else {
            return Task::none();
        };
        self.dialog = None;
        self.search_hits.clear();
        self.voice.view = false;
        let now = self.now;
        let beside = hit.thread.is_none()
            && self
                .chat
                .as_ref()
                .map(|c| c.nav_of(&hit.channel))
                .is_some_and(|nav| self.dm_beside(&nav));
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        if let Some(thread) = &hit.thread {
            if !chat.threads.jump_to(thread, &hit.id, now) {
                self.message_gone();
                return Task::none();
            }
            self.lanes.open(Lane::Threads);
            return go_to(Id::new(THREAD_TIMELINE), &hit.id);
        }
        let nav = chat.nav_of(&hit.channel);
        let mut list = Id::new(TIMELINE);
        let open = if chat.nav == nav {
            Task::none()
        } else if beside {
            let task = self.open_beside(nav.clone());
            if let Some(id) = self.extras.find(&nav) {
                list = crate::extras::timeline_id(id);
            }
            task
        } else {
            let effects = chat.visit(|chat| chat.navigate(&nav));
            self.after_navigation(effects)
        };
        let jump = self
            .chat
            .as_mut()
            .map(|c| c.jump_to(&hit.channel, &hit.id, now));
        if jump == Some(Jump::Show) {
            self.held = Some((hit.channel.clone(), hit.id.clone()));
            Task::batch([open, go_to(list, &hit.id)])
        } else {
            self.message_gone();
            open
        }
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
