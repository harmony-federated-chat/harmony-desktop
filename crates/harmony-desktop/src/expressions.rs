// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Custom emoji, stickers and pins (harmony-chat §2.16, §2.17): the emoji picker, the pinned
//! messages panel and the "Emoji & stickers" tab of the moderation screen. State, messages and
//! what they do; the widgets are in [`crate::view_expressions`].

use std::path::PathBuf;
use std::sync::Arc;

use iced::widget::{image as iced_image, operation, text_editor};
use iced::{Task, widget::scrollable};

use crate::app::Dialog;
use crate::app::{App, Msg, TIMELINE};
use crate::backend::{
    BackendError, ChannelId, CommunityId, CustomEmoji, Delivery, EmojiGroup, MAX_PINS, Message,
    MessageId, Picture, Pin, Sticker,
};
use crate::emoji_data::UNICODE;
use crate::moderation::{ModMsg, ModTab};
use crate::picker::{ChosenImage, PickError};
use crate::state::{Chat, Effect, Nav};

type Res<T> = Result<T, BackendError>;

/// Said when an emoji of another community went as its name only.
pub const SENT_AS_TEXT: &str = "An emoji was sent as text.";

/// Longest and shortest name of an emoji or sticker (spec §2.16.1).
pub const NAME_MIN: usize = 2;
pub const NAME_MAX: usize = 32;
/// Longest sticker description.
pub const DESCRIPTION_MAX: usize = 100;
/// Bytes of an emoji picture and of a sticker picture, and the counts per community (spec §7).
pub const EMOJI_BYTES: u64 = 512 * 1024;
pub const STICKER_BYTES: u64 = 1024 * 1024;
pub const MAX_STATIC_EMOJI: usize = 50;
pub const MAX_ANIMATED_EMOJI: usize = 50;
pub const MAX_STICKERS: usize = 30;

// ---- pure helpers ----

/// What the picker shows in its grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Custom(CustomEmoji),
    /// An emoji of another community than the channel's.
    Foreign(CustomEmoji, Origin),
    /// A Unicode emoji and the words that find it.
    Unicode(&'static str, &'static str),
}

/// Where an emoji of another community is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub community: CommunityId,
    pub name: String,
    pub sendable: bool,
}

/// Where the picture of a custom emoji comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmojiRef {
    /// The community's own copy, by the emoji's id.
    Community(CommunityId, String),
    /// A status's, of a community (or a server, by domain) whose emoji this account does not
    /// have the list of. Kept apart from the communities' own.
    Status(CommunityId, String),
    /// What came with a message or reaction of the channel.
    Sent {
        channel: ChannelId,
        id: String,
        pictures: Vec<Picture>,
    },
}

impl EmojiRef {
    /// The key of the picture in the image cache.
    pub fn key(&self) -> String {
        match self {
            Self::Community(_, id) => id.clone(),
            Self::Status(scope, id) => format!("status:{}/{id}", scope.0),
            // By what the pictures are, never the emoji's id: that is the community's copy.
            Self::Sent { pictures, .. } => {
                let mut digests: Vec<_> = pictures.iter().map(|p| p.digest.to_b64u()).collect();
                digests.dedup();
                format!("sent:{}", digests.join(","))
            }
        }
    }

    /// Which files a fetch of it tries. Pictures of the same [`EmojiRef::key`] look alike, but
    /// one that failed says nothing about other files.
    pub fn attempt(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        if let Self::Sent { pictures, .. } = self {
            for p in pictures {
                let file = &p.file;
                (
                    &p.id,
                    p.size,
                    &file.key.0,
                    &file.nonce_prefix.0,
                    &file.sha256.0,
                )
                    .hash(&mut h);
            }
        }
        h.finish()
    }
}

/// The composer a message waits in until the usable emoji are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFrom {
    Composer,
    Thread,
    Lane(u32),
}

/// A send that waits, and the draft it was begun with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resume {
    pub from: SendFrom,
    pub text: String,
}

/// The name an emoji is listed under: its first keywords, as few as make it differ from every
/// other emoji's (`party_celebrate` and `party_popper`, not two `party`), joined by `_`.
pub fn unicode_label(glyph: &str, words: &str) -> String {
    let label = shortest_label(glyph, words);
    // Two entries with the same words would still collide: the table position tells them apart.
    let twin = UNICODE
        .iter()
        .any(|(g, w)| *g != glyph && shortest_label(g, w) == label);
    match UNICODE.iter().position(|(g, _)| *g == glyph) {
        Some(i) if twin => format!("{label}_{i}"),
        _ => label,
    }
}

fn shortest_label(glyph: &str, words: &str) -> String {
    let own: Vec<&str> = words.split(' ').collect();
    for k in 1..=own.len() {
        let unique = UNICODE.iter().filter(|(g, _)| *g != glyph).all(|(_, w)| {
            !(w.split(' ').count() >= k && w.split(' ').take(k).eq(own.iter().take(k).copied()))
        });
        if unique {
            return own[..k].join("_");
        }
    }
    own.join("_")
}

impl Pick {
    /// What the suggestion list shows: `name` of a custom emoji, a unique name of a Unicode one.
    pub fn label(&self) -> String {
        match self {
            Self::Custom(e) | Self::Foreign(e, _) => e.name.clone(),
            Self::Unicode(g, w) => unicode_label(g, w),
        }
    }

    /// Listed, but cannot be used here.
    pub fn blocked(&self) -> bool {
        matches!(self, Self::Foreign(_, from) if !from.sendable)
    }

    /// What goes into the message or the reaction.
    pub fn text(&self) -> String {
        match self {
            Self::Custom(e) | Self::Foreign(e, _) => e.token(),
            Self::Unicode(g, _) => (*g).to_owned(),
        }
    }
}

/// The emoji matching `query` (a part of a name or a keyword; case, spaces and colons do not
/// matter): the community's custom emoji first, then the Unicode ones.
pub fn search_emoji(query: &str, custom: &[CustomEmoji]) -> Vec<Pick> {
    let q = query.trim().trim_matches(':').to_lowercase();
    let mut out: Vec<Pick> = custom
        .iter()
        .filter(|e| e.name.contains(&q))
        .cloned()
        .map(Pick::Custom)
        .collect();
    out.extend(
        UNICODE
            .iter()
            .filter(|(_, words)| q.is_empty() || words.contains(&q))
            .map(|(g, w)| Pick::Unicode(g, w)),
    );
    out
}

/// The stickers whose name or description contains `query`.
pub fn search_stickers<'a>(query: &str, stickers: &'a [Sticker]) -> Vec<&'a Sticker> {
    let q = query.trim().trim_matches(':').to_lowercase();
    stickers
        .iter()
        .filter(|s| s.name.contains(&q) || s.description.to_lowercase().contains(&q))
        .collect()
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
}

/// Whether `text` holds a `:name:` that is no token.
pub fn has_shortcode(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).any(|i| {
        // The same start as `expand_shortcodes` accepts, so a time like 12:30:45 is none.
        if chars[i] != ':' || (i > 0 && (chars[i - 1] == '<' || chars[i - 1].is_alphanumeric())) {
            return false;
        }
        let name = chars[i + 1..]
            .iter()
            .take_while(|c| is_name_char(**c))
            .count();
        (NAME_MIN..=NAME_MAX).contains(&name) && chars.get(i + 1 + name) == Some(&':')
    })
}

/// Turns `:name:` of known emoji into `<:name:id>`. Text inside an existing `<...>` token and
/// things like `12:30:45` are left alone.
pub fn expand_shortcodes(text: &str, emoji: &[CustomEmoji]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        // An existing token: copy up to its `>`.
        if chars[i] == '<'
            && let Some(end) = chars[i..]
                .iter()
                .position(|&c| c == '>' || c.is_whitespace())
            && chars[i + end] == '>'
        {
            out.extend(&chars[i..=i + end]);
            i += end + 1;
            continue;
        }
        if chars[i] == ':' && (i == 0 || !chars[i - 1].is_alphanumeric()) {
            let len = chars[i + 1..]
                .iter()
                .take_while(|&&c| is_name_char(c))
                .count();
            let closes = chars.get(i + 1 + len) == Some(&':');
            if closes && (NAME_MIN..=NAME_MAX).contains(&len) {
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                if let Some(e) = emoji.iter().find(|e| e.name == name) {
                    out.push_str(&e.token());
                    i += len + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Whether `name` is a valid name of an emoji or sticker.
pub fn check_name(name: &str) -> Result<(), String> {
    let n = name.chars().count();
    if (NAME_MIN..=NAME_MAX).contains(&n) && name.chars().all(is_name_char) {
        Ok(())
    } else {
        Err(format!(
            "A name is {NAME_MIN} to {NAME_MAX} characters: a-z, 0-9 and _."
        ))
    }
}

/// A name to start from, made of a file name: `Party Parrot.gif` is `party_parrot`.
pub fn suggest_name(file_name: &str) -> String {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(s, _)| s);
    let mut name: String = stem
        .to_lowercase()
        .chars()
        .map(|c| if is_name_char(c) { c } else { '_' })
        .collect();
    name.truncate(NAME_MAX);
    let name = name.trim_matches('_').to_owned();
    if name.chars().count() < NAME_MIN {
        String::new()
    } else {
        name
    }
}

/// The `:name:` of an emoji given as `<:name:id>`; anything else as it is.
pub fn emoji_label(emoji: &str) -> String {
    match parse_token(emoji) {
        Some((name, _)) => format!(":{name}:"),
        None => emoji.to_owned(),
    }
}

/// `(name, id)` of a `<:name:id>` token.
pub fn parse_token(text: &str) -> Option<(&str, &str)> {
    let (name, id) = text
        .strip_prefix("<:")?
        .strip_suffix('>')?
        .split_once(':')?;
    (!name.is_empty() && !id.is_empty() && !id.contains(':')).then_some((name, id))
}

// ---- the picker ----

/// What picking an emoji does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickTarget {
    /// Put it into the message being written.
    Composer,
    /// Put it into the open thread's message.
    Thread,
    /// Put it into an extra chat lane's message.
    Extra(u32),
    /// React to this message with it.
    React(MessageId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickTab {
    Emoji,
    Stickers,
}

pub struct Picker {
    pub target: PickTarget,
    pub tab: PickTab,
    pub query: String,
}

// ---- the settings tab ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Emoji,
    Sticker,
}

/// An emoji or sticker being renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editing {
    pub id: String,
    pub name: String,
    pub description: String,
}

/// The "Emoji & stickers" tab of the moderation screen.
pub struct ExprTab {
    pub kind: Kind,
    /// The name and description typed for the next upload.
    pub name: String,
    pub description: String,
    /// The picture chosen for it, with its preview.
    pub chosen: Option<(PathBuf, iced_image::Handle)>,
    /// Where the file dialog is not available, the path is typed.
    pub typed_path: bool,
    pub path_text: String,
    pub editing: Option<Editing>,
    /// The one being deleted, waiting for the second click.
    pub confirm_delete: Option<String>,
    pub busy: bool,
    pub notice: Option<String>,
}

impl Default for ExprTab {
    fn default() -> Self {
        Self {
            kind: Kind::Emoji,
            name: String::new(),
            description: String::new(),
            chosen: None,
            typed_path: false,
            path_text: String::new(),
            editing: None,
            confirm_delete: None,
            busy: false,
            notice: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ExprMsg {
    // the picker
    OpenPicker(PickTarget),
    ClosePicker,
    Tab(PickTab),
    Query(String),
    PickEmoji(String),
    PickSticker(String),
    // pins
    TogglePins,
    SetPin(MessageId, bool),
    PinsLoaded(ChannelId, Res<Vec<Pin>>),
    PinDone(ChannelId, Res<()>),
    // the settings tab
    SetKind(Kind),
    Name(String),
    Description(String),
    ChoosePicture,
    Chosen(Result<Option<ChosenImage>, PickError>),
    PathText(String),
    UsePath,
    Upload,
    StartEdit(String),
    EditName(String),
    EditDescription(String),
    SaveEdit,
    CancelEdit,
    Delete(String),
    Done(Res<String>),
    /// The usable emoji of a channel, and the send that waited for them.
    Usable(ChannelId, Res<Vec<EmojiGroup>>, Option<Resume>),
    /// A message with custom emoji is in or near view, or no longer (`true`: in a thread).
    Seen(bool, MessageId, bool),
    /// The picker was scrolled to the emoji of a community.
    SeenGroup(CommunityId),
}

impl From<ExprMsg> for Msg {
    fn from(m: ExprMsg) -> Self {
        Self::Expr(m)
    }
}

/// No token is longer than this: a name, an id and the punctuation.
const TOKEN_MAX: usize = 128;

/// The `<:name:id>` tokens of a text. Each `<` looks only [`TOKEN_MAX`] bytes ahead, so hostile
/// text takes no longer than any other.
pub(crate) fn tokens(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.match_indices('<').filter_map(|(i, _)| {
        let end = (text[i..].bytes().take(TOKEN_MAX)).position(|b| b == b'>')?;
        parse_token(&text[i..=i + end])
    })
}

/// Whether `m` shows a custom emoji.
pub fn has_custom_emoji(m: &Message) -> bool {
    tokens(&m.content).next().is_some()
        || m.reactions.iter().any(|r| parse_token(&r.emoji).is_some())
}

/// How long a send waits for the list of usable emoji before it goes as typed.
pub(crate) const USABLE_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// `work`, given up after `limit`.
pub(crate) async fn within<T>(
    limit: std::time::Duration,
    work: impl std::future::Future<Output = Res<T>>,
) -> Res<T> {
    (tokio::time::timeout(limit, work).await)
        .unwrap_or_else(|_| Err(BackendError("It took too long.".into())))
}

/// The pictures that came with `m` for the emoji `id`.
pub fn pictures_of(m: &Message, id: &str) -> Vec<Picture> {
    (m.emoji_pictures.iter())
        .filter(|e| e.id == id)
        .map(|e| e.picture.clone())
        .collect()
}

/// The emoji and stickers of the community the moderation screen shows.
fn open_expressions<'a>(
    app: &'a App,
    community: &CommunityId,
) -> Option<&'a crate::backend::Expressions> {
    app.chat.as_ref()?.detail(community).map(|d| &d.expressions)
}

impl App {
    /// The pictures of emoji and stickers in view: the open community's emoji, the stickers
    /// shown in the timeline or the picker, and everything on the settings tab.
    pub(crate) fn expression_images(&self) -> Vec<(Option<CommunityId>, String)> {
        let Some(chat) = &self.chat else {
            return vec![];
        };
        let mut out: Vec<(Option<CommunityId>, String)> = vec![];
        if let crate::state::Nav::Channel(g, c) = &chat.nav
            && let Some(d) = chat.detail(g)
        {
            let scope = Some(g.clone());
            out.extend(
                d.expressions
                    .emoji
                    .iter()
                    .map(|e| (scope.clone(), e.id.clone())),
            );
            if let Some(t) = chat.timeline(c) {
                out.extend(
                    t.messages
                        .iter()
                        .filter_map(|m| m.sticker.clone())
                        .map(|s| (scope.clone(), s)),
                );
            }
            if self
                .emoji_picker
                .as_ref()
                .is_some_and(|p| p.tab == PickTab::Stickers)
            {
                out.extend(
                    d.expressions
                        .stickers
                        .iter()
                        .map(|s| (scope.clone(), s.id.clone())),
                );
            }
            if self.lanes.is_open(crate::lanes::Lane::Pins) {
                out.extend(
                    chat.pins(c)
                        .iter()
                        .filter_map(|p| p.message.sticker.clone())
                        .map(|s| (scope.clone(), s)),
                );
            }
        }
        if let Some(m) = &self.moderation
            && m.tab == ModTab::Expressions
            && let Some(e) = open_expressions(self, &m.community)
        {
            let scope = Some(m.community.clone());
            out.extend(e.emoji.iter().map(|e| (scope.clone(), e.id.clone())));
            out.extend(e.stickers.iter().map(|s| (scope.clone(), s.id.clone())));
        }
        out
    }

    /// The conversation the picker chooses for.
    pub(crate) fn picker_nav(&self, chat: &Chat, target: &PickTarget) -> Nav {
        let of = |c: Option<ChannelId>| c.map_or_else(|| chat.nav.clone(), |c| chat.nav_of(&c));
        match target {
            PickTarget::Composer => chat.nav.clone(),
            PickTarget::Thread => of(chat.threads.open.as_ref().map(|o| o.channel.clone())),
            PickTarget::Extra(lane) => (self.extras.list.iter())
                .find(|x| x.id == *lane)
                .map_or_else(|| chat.nav.clone(), |x| x.nav.clone()),
            PickTarget::React(id) => of(chat.channel_of_message(id)),
        }
    }

    /// Asks what can be used in `channel`.
    pub(crate) fn ask_usable(&mut self, channel: ChannelId, resume: Option<Resume>) -> Task<Msg> {
        if let Some(chat) = &mut self.chat {
            chat.note_asked(channel.clone());
        }
        let asked = channel.clone();
        let waits = resume.is_some();
        self.call(
            move |b| {
                Box::pin(async move {
                    if waits {
                        within(USABLE_WAIT, b.usable_emoji(asked)).await
                    } else {
                        b.usable_emoji(asked).await
                    }
                })
            },
            move |r| ExprMsg::Usable(channel.clone(), r, resume.clone()).into(),
        )
    }

    /// The composers in which a `:name` is being typed, and their conversations.
    fn typing_emoji(&self) -> Vec<(SendFrom, ChannelId)> {
        let Some(chat) = &self.chat else {
            return vec![];
        };
        let typing = |content: &text_editor::Content| {
            let pos = content.cursor().position;
            content.line(pos.line).is_some_and(|line| {
                (line.text.get(..pos.column.min(line.text.len())))
                    .and_then(crate::richtext::emoji_query)
                    .is_some()
            })
        };
        let mut out = vec![];
        if typing(&self.composer)
            && let Some(c) = chat.current_channel()
        {
            out.push((SendFrom::Composer, c.clone()));
        }
        if typing(&self.thread_ui.draft)
            && let Some(o) = &chat.threads.open
        {
            out.push((SendFrom::Thread, o.channel.clone()));
        }
        for x in &self.extras.list {
            if typing(&x.ui.draft)
                && let Some(c) = x.channel()
            {
                out.push((SendFrom::Lane(x.id), c.clone()));
            }
        }
        out
    }

    /// Asks what can be used when a `:name` is begun, and once for a conversation in which a
    /// favourite may be an emoji of another community.
    pub(crate) fn sync_usable(&mut self) -> Task<Msg> {
        let typing = self.typing_emoji();
        let mut ask: Vec<ChannelId> = (typing.iter())
            .filter(|t| !self.emoji_asking.contains(t))
            .map(|(_, c)| c.clone())
            .collect();
        self.emoji_asking = typing;
        if let Some(chat) = &self.chat
            && let Some(c) = chat.current_channel()
            && !chat.was_asked(c)
            && !ask.contains(c)
            && (self.emoji_usage.quick(self.now, |_| true).iter())
                .any(|e| parse_token(e).is_some_and(|(_, id)| chat.custom_emoji(id).is_none()))
        {
            ask.push(c.clone());
        }
        Task::batch(ask.into_iter().map(|c| self.ask_usable(c, None)))
    }

    fn usable_arrived(
        &mut self,
        channel: &ChannelId,
        result: Res<Vec<EmojiGroup>>,
        resume: Option<Resume>,
    ) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        match result {
            Ok(groups) => chat.set_usable(channel.clone(), groups),
            // A send that waits goes out with what is known.
            Err(_) if !chat.has_usable(channel) => chat.set_usable(channel.clone(), vec![]),
            Err(_) => {}
        }
        // Open suggestions gain the new ones.
        for (from, c) in self.typing_emoji() {
            if &c != channel {
                continue;
            }
            let Some(chat) = &self.chat else { break };
            match from {
                SendFrom::Composer => self.refresh_mention(),
                SendFrom::Thread => {
                    self.thread_ui.mention =
                        crate::compose_keys::mention_popup(chat, &self.thread_ui.draft);
                }
                SendFrom::Lane(id) => {
                    if let Some(x) = self.extras.get_mut(id) {
                        x.ui.mention =
                            crate::compose_keys::mention_popup_in(chat, &x.nav, &x.ui.draft);
                    }
                }
            }
        }
        let Some(Resume { from, text }) = resume else {
            return Task::none();
        };
        // Only the draft the send was begun with, still where it was.
        let chat = self.chat.as_ref();
        let same = match from {
            SendFrom::Composer => {
                chat.and_then(|c| c.current_channel()) == Some(channel)
                    && self.composer.text() == text
            }
            SendFrom::Thread => {
                let open = chat.and_then(|c| c.threads.open.as_ref());
                open.is_some_and(|o| &o.channel == channel) && self.thread_ui.draft.text() == text
            }
            SendFrom::Lane(id) => (self.extras.list.iter())
                .find(|x| x.id == id)
                .is_some_and(|x| x.channel() == Some(channel) && x.ui.draft.text() == text),
        };
        if !same {
            return Task::none();
        }
        let answered = |app: &mut Self, yes| {
            if let Some(chat) = &mut app.chat {
                chat.usable_answered = yes;
            }
        };
        answered(self, true);
        let task = match from {
            SendFrom::Composer => self.update(Msg::Submit),
            SendFrom::Thread => self.update(Msg::Thread(crate::threads::ThreadMsg::Send)),
            SendFrom::Lane(id) => self.update(Msg::Extra(crate::extras::ExtraMsg::Send(id))),
        };
        answered(self, false);
        task
    }

    /// Where the pictures of the custom emoji in view come from.
    pub(crate) fn emoji_refs(&self) -> Vec<EmojiRef> {
        let Some(chat) = &self.chat else {
            return vec![];
        };
        let mut out: Vec<EmojiRef> = vec![];
        let message = |out: &mut Vec<EmojiRef>, nav: &Nav, m: &Message| {
            let mine = matches!(m.delivery, Delivery::Sending);
            for (_, id) in tokens(&m.content) {
                out.extend(chat.emoji_ref(nav, id, &pictures_of(m, id), mine));
            }
            for r in &m.reactions {
                if let Some((_, id)) = parse_token(&r.emoji) {
                    out.extend(chat.emoji_ref(nav, id, &r.pictures, r.tag.is_none()));
                }
            }
        };
        let mut channels: Vec<&ChannelId> = chat.current_channel().into_iter().collect();
        channels.extend(self.extras.list.iter().filter_map(|x| x.channel()));
        for c in channels {
            let nav = chat.nav_of(c);
            for m in chat.timeline(c).into_iter().flat_map(|t| &t.messages) {
                if self.emoji_seen.contains(&(false, m.id.clone())) {
                    message(&mut out, &nav, m);
                }
            }
        }
        if let Some(o) = &chat.threads.open {
            let nav = chat.nav_of(&o.channel);
            for m in &o.messages {
                if self.emoji_seen.contains(&(true, m.id.clone())) {
                    message(&mut out, &nav, m);
                }
            }
        }
        if self.lanes.is_open(crate::lanes::Lane::Pins)
            && let Some(c) = chat.current_channel()
        {
            for p in chat.pins(c) {
                message(&mut out, &chat.nav_of(c), &p.message);
            }
        }
        // The choices: the picker's, the suggestions' and the quick reactions.
        if let Some(p) = &self.emoji_picker {
            for g in chat.emoji_groups(&self.picker_nav(chat, &p.target)) {
                if !self.picker_seen.contains(&g.community) {
                    continue;
                }
                let own = |e: CustomEmoji| EmojiRef::Community(g.community.clone(), e.id);
                out.extend(g.emoji.into_iter().map(own));
            }
            // The favourites at the top may be of a group further down.
            for e in self.emoji_usage.top(18, self.now, |_| true) {
                if let Some((_, id)) = parse_token(&e) {
                    let nav = self.picker_nav(chat, &p.target);
                    out.extend(chat.emoji_ref(&nav, id, &[], true));
                }
            }
        }
        let popups = [self.mention.as_ref(), self.thread_ui.mention.as_ref()];
        let lanes = self.extras.list.iter().map(|x| x.ui.mention.as_ref());
        for pick in popups
            .into_iter()
            .chain(lanes)
            .flatten()
            .flat_map(|p| &p.emoji)
        {
            if let Pick::Foreign(e, from) = pick {
                out.push(EmojiRef::Community(from.community.clone(), e.id.clone()));
            }
        }
        for e in self.emoji_usage.quick(self.now, |_| true) {
            if let Some((_, id)) = parse_token(&e) {
                out.extend(chat.emoji_ref(&chat.nav, id, &[], true));
            }
        }
        out.extend(chat.status_emoji_refs(self.now));
        if let Some(Dialog::Status(f)) = &self.dialog {
            out.extend(f.emoji.as_ref().and_then(|e| chat.status_emoji_ref(e)));
            if f.choosing {
                let all = chat.all_emoji();
                let shown = search_emoji(&f.emoji_query, &all).into_iter();
                for pick in shown.take(crate::view_status::SHOWN) {
                    if let Pick::Custom(e) = pick
                        && let Some(g) = chat.emoji_community(&e.id)
                    {
                        out.push(EmojiRef::Community(g.clone(), e.id.clone()));
                    }
                }
            }
        }
        out
    }

    pub(crate) fn update_expr(&mut self, msg: ExprMsg) -> Task<Msg> {
        use ExprMsg as E;
        match msg {
            E::Seen(thread, id, true) => {
                self.emoji_seen.insert((thread, id));
            }
            E::Seen(thread, id, false) => {
                self.emoji_seen.remove(&(thread, id));
            }
            E::SeenGroup(community) => {
                self.picker_seen.insert(community);
            }
            E::Usable(channel, result, resume) => {
                return self.usable_arrived(&channel, result, resume);
            }
            E::OpenPicker(target) => {
                // The same button again closes it.
                if self
                    .emoji_picker
                    .as_ref()
                    .is_some_and(|p| p.target == target)
                {
                    self.emoji_picker = None;
                    return Task::none();
                }
                let channel =
                    (self.chat.as_ref()).and_then(|chat| match self.picker_nav(chat, &target) {
                        Nav::Channel(_, c) | Nav::Dm(c) => Some(c),
                        Nav::Home => None,
                    });
                self.emoji_picker = Some(Picker {
                    target,
                    tab: PickTab::Emoji,
                    query: String::new(),
                });
                // Asked every time: nothing says when this changes.
                let asked = channel.map_or_else(Task::none, |c| self.ask_usable(c, None));
                return Task::batch([operation::focus("emoji-search"), asked]);
            }
            E::ClosePicker => self.emoji_picker = None,
            E::Tab(t) => {
                if let Some(p) = &mut self.emoji_picker {
                    p.tab = t;
                }
            }
            E::Query(q) => {
                if let Some(p) = &mut self.emoji_picker {
                    p.query = q;
                }
            }
            E::PickEmoji(text) => {
                let Some(p) = self.emoji_picker.take() else {
                    return Task::none();
                };
                match p.target {
                    PickTarget::Composer => {
                        self.note_emoji(&text);
                        // A token gets a space after it so that typing goes on.
                        let text = if parse_token(&text).is_some() {
                            format!("{text} ")
                        } else {
                            text
                        };
                        self.composer
                            .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                                Arc::new(text),
                            )));
                        return operation::focus("composer");
                    }
                    PickTarget::Thread => {
                        self.note_emoji(&text);
                        let text = if parse_token(&text).is_some() {
                            format!("{text} ")
                        } else {
                            text
                        };
                        self.thread_ui.draft.perform(text_editor::Action::Edit(
                            text_editor::Edit::Paste(Arc::new(text)),
                        ));
                        return operation::focus("thread-composer");
                    }
                    PickTarget::Extra(lane) => {
                        self.note_emoji(&text);
                        let text = if parse_token(&text).is_some() {
                            format!("{text} ")
                        } else {
                            text
                        };
                        if let Some(x) = self.extras.get_mut(lane) {
                            x.ui.draft.perform(text_editor::Action::Edit(
                                text_editor::Edit::Paste(Arc::new(text)),
                            ));
                        }
                        return operation::focus(crate::extras::composer_id(lane));
                    }
                    PickTarget::React(id) => return self.update(Msg::React(id, text)),
                }
            }
            E::PickSticker(id) => return self.send_sticker(&id),
            E::TogglePins => {
                self.toggle_lane(crate::lanes::Lane::Pins);
                self.emoji_picker = None;
                if self.lanes.is_open(crate::lanes::Lane::Pins)
                    && let Some(c) = self
                        .chat
                        .as_ref()
                        .and_then(|c| c.current_channel().cloned())
                {
                    return self.run_effects(vec![Effect::LoadPins(c)]);
                }
            }
            E::SetPin(id, pinned) => {
                let Some(chat) = &self.chat else {
                    return Task::none();
                };
                // A message of an extra lane is pinned in its own channel.
                let Some(ch) = chat
                    .channel_of_message(&id)
                    .or_else(|| chat.current_channel().cloned())
                else {
                    return Task::none();
                };
                if !chat.can_pin(&ch) {
                    return Task::none();
                }
                if pinned && chat.pins(&ch).len() >= MAX_PINS {
                    self.toast(format!(
                        "A channel can have {MAX_PINS} pins. Unpin one first."
                    ));
                    return Task::none();
                }
                let c2 = ch.clone();
                return self.call(
                    move |b| Box::pin(async move { b.set_pinned(c2, id, pinned).await }),
                    move |r| ExprMsg::PinDone(ch.clone(), r).into(),
                );
            }
            E::PinsLoaded(channel, result) => match result {
                Ok(pins) => {
                    if let Some(chat) = &mut self.chat {
                        chat.set_pins(&channel, pins);
                    }
                }
                Err(e) => eprintln!("pins not loaded: {}", e.0),
            },
            E::PinDone(channel, result) => {
                if let Err(e) = result {
                    self.toast(e.0);
                }
                return self.run_effects(vec![Effect::LoadPins(channel)]);
            }
            other => return self.update_expr_tab(other),
        }
        Task::none()
    }

    /// Sends a sticker of the open community as a message.
    fn send_sticker(&mut self, id: &str) -> Task<Msg> {
        self.emoji_picker = None;
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        if let Some(ch) = chat.current_channel() {
            let wait = chat.slow_remaining(ch, crate::backend::now_ms());
            if wait > 0 {
                self.toast(format!("Slow mode: you can send again in {wait} s."));
                return Task::none();
            }
        }
        let Some((channel, client_id)) = chat.send_sticker(id, crate::backend::now_ms()) else {
            return Task::none();
        };
        let sticker = id.to_owned();
        let (c2, id2) = (channel.clone(), client_id.clone());
        Task::batch([
            self.call(
                move |b| Box::pin(async move { b.send_sticker(c2, id2, sticker).await }),
                move |result| Msg::SendDone {
                    channel: channel.clone(),
                    client_id: client_id.clone(),
                    result,
                },
            ),
            operation::snap_to(TIMELINE, scrollable::RelativeOffset::START),
        ])
    }

    /// The settings tab shows the community of the moderation screen.
    fn update_expr_tab(&mut self, msg: ExprMsg) -> Task<Msg> {
        use ExprMsg as E;
        let Some(m) = &mut self.moderation else {
            return Task::none();
        };
        let community = m.community.clone();
        let t = &mut m.expr;
        match msg {
            E::SetKind(k) => {
                t.kind = k;
                t.editing = None;
                t.confirm_delete = None;
                t.notice = None;
            }
            E::Name(s) => t.name = typed_name(&s),
            E::Description(s) => t.description = s,
            E::ChoosePicture => {
                t.notice = None;
                let picker = Arc::clone(&self.picker);
                let limit = if t.kind == Kind::Emoji {
                    EMOJI_BYTES
                } else {
                    STICKER_BYTES
                };
                return Task::perform(async move { choose_picture(&*picker, limit).await }, |r| {
                    ExprMsg::Chosen(r).into()
                });
            }
            E::PathText(s) => t.path_text = s,
            E::UsePath => {
                let path = PathBuf::from(t.path_text.trim());
                let limit = if t.kind == Kind::Emoji {
                    EMOJI_BYTES
                } else {
                    STICKER_BYTES
                };
                return Task::perform(
                    async move { load_picture(path, limit).await.map(Some) },
                    |r| ExprMsg::Chosen(r).into(),
                );
            }
            E::Chosen(result) => match result {
                Ok(Some(img)) => {
                    let d = img.preview;
                    let handle = iced_image::Handle::from_rgba(d.width, d.height, d.rgba);
                    if t.name.trim().is_empty()
                        && let Some(n) = img.path.file_name()
                    {
                        t.name = suggest_name(&n.to_string_lossy());
                    }
                    t.chosen = Some((img.path, handle));
                    t.notice = None;
                }
                Ok(None) => {}
                Err(PickError::Unavailable(why)) => {
                    t.typed_path = true;
                    t.notice = Some(format!("{why} Type where the picture is instead."));
                }
                Err(e) => t.notice = Some(e.to_string()),
            },
            E::Upload => {
                if t.busy {
                    return Task::none();
                }
                let name = t.name.trim().to_owned();
                if let Err(e) = check_name(&name) {
                    t.notice = Some(e);
                    return Task::none();
                }
                let Some((path, _)) = t.chosen.clone() else {
                    t.notice = Some("Choose a picture first.".into());
                    return Task::none();
                };
                if t.description.chars().count() > DESCRIPTION_MAX {
                    t.notice = Some(format!(
                        "A description is at most {DESCRIPTION_MAX} characters."
                    ));
                    return Task::none();
                }
                let (kind, description) = (t.kind, t.description.trim().to_owned());
                let counts = open_expressions(self, &community).map(|e| {
                    (
                        e.emoji.iter().filter(|x| !x.animated).count(),
                        e.emoji.iter().filter(|x| x.animated).count(),
                        e.stickers.len(),
                    )
                });
                let Some(m) = &mut self.moderation else {
                    return Task::none();
                };
                // The host says no too; this saves the upload.
                if let Some((statics, animated, stickers)) = counts {
                    let full = match kind {
                        Kind::Emoji => {
                            statics >= MAX_STATIC_EMOJI && animated >= MAX_ANIMATED_EMOJI
                        }
                        Kind::Sticker => stickers >= MAX_STICKERS,
                    };
                    if full {
                        m.expr.notice = Some("This community has all the emoji or stickers it can have. Delete one first.".into());
                        return Task::none();
                    }
                }
                m.expr.busy = true;
                m.expr.notice = None;
                let c = community.clone();
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            match kind {
                                Kind::Emoji => b
                                    .create_emoji(c, name.clone(), path)
                                    .await
                                    .map(|e| format!("Added :{}:", e.name)),
                                Kind::Sticker => b
                                    .create_sticker(c, name.clone(), description, path)
                                    .await
                                    .map(|s| format!("Added the sticker {}", s.name)),
                            }
                        })
                    },
                    |r| ExprMsg::Done(r).into(),
                );
            }
            E::StartEdit(id) => {
                t.confirm_delete = None;
                let found = open_expressions(self, &community).and_then(|e| {
                    match self.moderation.as_ref().map(|m| m.expr.kind) {
                        Some(Kind::Emoji) => e.emoji.iter().find(|x| x.id == id).map(|x| Editing {
                            id: id.clone(),
                            name: x.name.clone(),
                            description: String::new(),
                        }),
                        _ => e.stickers.iter().find(|x| x.id == id).map(|x| Editing {
                            id: id.clone(),
                            name: x.name.clone(),
                            description: x.description.clone(),
                        }),
                    }
                });
                if let Some(m) = &mut self.moderation {
                    m.expr.editing = found;
                }
            }
            E::EditName(s) => {
                if let Some(e) = &mut t.editing {
                    e.name = typed_name(&s);
                }
            }
            E::EditDescription(s) => {
                if let Some(e) = &mut t.editing {
                    e.description = s;
                }
            }
            E::CancelEdit => t.editing = None,
            E::SaveEdit => {
                let Some(e) = t.editing.clone() else {
                    return Task::none();
                };
                if let Err(msg) = check_name(e.name.trim()) {
                    t.notice = Some(msg);
                    return Task::none();
                }
                t.busy = true;
                t.notice = None;
                let (kind, c) = (t.kind, community.clone());
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            let name = e.name.trim().to_owned();
                            match kind {
                                Kind::Emoji => b
                                    .rename_emoji(c, e.id, name.clone())
                                    .await
                                    .map(|()| format!("Renamed to :{name}:")),
                                Kind::Sticker => b
                                    .update_sticker(c, e.id, name.clone(), e.description)
                                    .await
                                    .map(|()| format!("Saved the sticker {name}")),
                            }
                        })
                    },
                    |r| ExprMsg::Done(r).into(),
                );
            }
            E::Delete(id) => {
                // The first click asks, the second deletes.
                if t.confirm_delete.as_deref() != Some(&id) {
                    t.confirm_delete = Some(id);
                    return Task::none();
                }
                t.confirm_delete = None;
                t.busy = true;
                let (kind, c) = (t.kind, community.clone());
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            match kind {
                                Kind::Emoji => {
                                    b.delete_emoji(c, id).await.map(|()| "Deleted.".to_owned())
                                }
                                Kind::Sticker => b
                                    .delete_sticker(c, id)
                                    .await
                                    .map(|()| "Deleted.".to_owned()),
                            }
                        })
                    },
                    |r| ExprMsg::Done(r).into(),
                );
            }
            E::Done(result) => {
                t.busy = false;
                match result {
                    Ok(note) => {
                        t.notice = Some(note);
                        t.name.clear();
                        t.description.clear();
                        t.chosen = None;
                        t.path_text.clear();
                        t.editing = None;
                        return self.run_effects(vec![Effect::LoadCommunity(community)]);
                    }
                    Err(e) => t.notice = Some(e.0),
                }
            }
            _ => {}
        }
        Task::none()
    }

    /// The test hook of `HARMONY_MOCK_OPEN`: `emoji`, `stickers`, `react`, `pins`, `select` or
    /// `expressions` (the tab of the moderation screen).
    pub(crate) fn open_expression_demo(&mut self, name: &str) -> Option<Task<Msg>> {
        let target = match name {
            "emoji" | "stickers" => {
                // Some favourites, for the "Frequently used" row.
                for (e, n) in [("🦀", 3), ("🔥", 2), ("🎉", 1)] {
                    for _ in 0..n {
                        self.emoji_usage.record(e, self.now);
                    }
                }
                let channel = self.chat.as_ref()?.current_channel()?.clone();
                self.emoji_picker = Some(Picker {
                    target: PickTarget::Composer,
                    tab: if name == "stickers" {
                        PickTab::Stickers
                    } else {
                        PickTab::Emoji
                    },
                    query: String::new(),
                });
                // As the button does.
                return Some(self.ask_usable(channel, None));
            }
            "react" => {
                let ch = self.chat.as_ref()?.current_channel()?.clone();
                let id = self
                    .chat
                    .as_ref()?
                    .timeline(&ch)?
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.delivery == Delivery::Sent)?
                    .id
                    .clone();
                PickTarget::React(id)
            }
            "select" => {
                self.marking.ask();
                return None;
            }
            "jump" => {
                // The history is still loading: jump to a message in the middle of it a
                // moment later, as the pins panel would.
                return Some(Task::perform(
                    async { tokio::time::sleep(std::time::Duration::from_millis(600)).await },
                    |()| Msg::Locate(crate::app::JumpMsg::Demo),
                ));
            }
            "pins" => {
                self.lanes.open(crate::lanes::Lane::Pins);
                let ch = self.chat.as_ref()?.current_channel()?.clone();
                return Some(self.run_effects(vec![Effect::LoadPins(ch)]));
            }
            "expressions" => {
                let c = self.chat.as_ref()?.current_community()?.clone();
                return Some(
                    self.update(Msg::Moderation(ModMsg::Open(c)))
                        .chain(Task::done(Msg::Moderation(ModMsg::Tab(
                            ModTab::Expressions,
                        )))),
                );
            }
            _ => return None,
        };
        self.emoji_picker = Some(Picker {
            target,
            tab: PickTab::Emoji,
            query: String::new(),
        });
        Some(Task::none())
    }
}

/// Asks for a picture of an emoji or sticker and checks it.
pub async fn choose_picture(
    picker: &dyn crate::picker::FilePicker,
    limit: u64,
) -> Result<Option<ChosenImage>, PickError> {
    match picker.pick_expression().await? {
        Some(path) => load_picture(path, limit).await.map(Some),
        None => Ok(None),
    }
}

/// Reads a picture of an emoji or sticker: PNG, GIF or WebP, at most `limit` bytes.
pub async fn load_picture(path: PathBuf, limit: u64) -> Result<ChosenImage, PickError> {
    let name = path.file_name().map_or_else(
        || "That file".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|e| PickError::Invalid(format!("{name}: {e}")))?;
    if meta.len() > limit {
        return Err(PickError::Invalid(format!(
            "{name} is larger than {} KB, the most this picture can be.",
            limit / 1024
        )));
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| PickError::Invalid(format!("{name}: {e}")))?;
    match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Png | image::ImageFormat::Gif | image::ImageFormat::WebP) => {
            crate::picker::checked(path, bytes).await
        }
        _ => Err(PickError::Invalid(format!(
            "{name} is not a PNG, GIF or WebP picture."
        ))),
    }
}

/// An emoji or sticker name as typed, kept to what names allow (`a-z0-9_`): capitals become small
/// letters, spaces and dashes become `_`, anything else is dropped.
pub fn typed_name(typed: &str) -> String {
    typed
        .chars()
        .filter_map(|c| match c {
            'a'..='z' | '0'..='9' | '_' => Some(c),
            'A'..='Z' => Some(c.to_ascii_lowercase()),
            ' ' | '-' => Some('_'),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn no_two_unicode_emoji_share_a_label() {
        let mut seen = std::collections::HashMap::new();
        for (g, w) in UNICODE {
            let label = unicode_label(g, w);
            assert!(
                !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            );
            if let Some(other) = seen.insert(label.clone(), *g) {
                panic!("{label} names both {other} and {g}");
            }
        }
    }

    #[test]
    fn a_suggestion_list_has_distinct_labels_and_each_label_picks_its_own_emoji() {
        for q in ["pa", "party", "smile", "sm", "he"] {
            let picks = search_emoji(q, &[]);
            let labels: Vec<String> = picks.iter().map(Pick::label).collect();
            let mut uniq = labels.clone();
            uniq.sort();
            uniq.dedup();
            assert_eq!(uniq.len(), labels.len(), "{q}: {labels:?}");
        }
        let party = Pick::Unicode("\u{1F973}", "party celebrate birthday");
        let popper = Pick::Unicode("\u{1F389}", "party popper tada celebrate hooray");
        assert_ne!(party.label(), popper.label());
    }
}

#[cfg(test)]
mod name_tests {
    use super::typed_name;

    #[test]
    fn a_typed_name_keeps_to_the_allowed_letters() {
        assert_eq!(typed_name("Party Parrot"), "party_parrot");
        assert_eq!(typed_name("blob-Cat2"), "blob_cat2");
        assert_eq!(typed_name("héllo!:"), "hllo");
    }
}
