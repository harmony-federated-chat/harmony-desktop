// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! System notifications of new messages: one per conversation (channel, DM or thread), replaced
//! by the next message there and withdrawn when the conversation is read. The rule is
//! [`crate::notif::should_notify`], the platform side [`crate::callnotify`].

use std::collections::HashMap;
use std::time::{Duration, Instant};

use iced::Task;
use iced::window::UserAttention;

use super::{App, Msg};
use crate::backend::{
    Attachment, ChannelId, Delivery, Event, LOCKED_TEXT, Message, MessageId, ThreadId,
};
use crate::notif::{Arrival, should_notify};
use crate::state::{Chat, Nav};

/// A conversation sounds at most once in this time.
const SOUND_GAP: Duration = Duration::from_secs(2);
/// How many messages of conversations not listed yet are kept for when they are.
const WAITING: usize = 32;
/// The longest title and body, and the longest name of a writer (characters).
const TITLE: usize = 80;
const BODY: usize = 200;
const NAME: usize = 40;

/// The message notifications of this session.
#[derive(Debug, Default)]
pub(crate) struct Notices {
    shown: HashMap<String, Notice>,
    /// Per notification: the newest message told of, and when it last sounded.
    told: HashMap<String, (MessageId, Instant)>,
    /// Messages of a conversation that is not known here yet (a new DM).
    waiting: Vec<Message>,
}

/// One notification on screen: where it leads.
#[derive(Debug, Clone)]
struct Notice {
    nav: Nav,
    thread: Option<ThreadId>,
    last: MessageId,
    /// The conversation was open (without the focus): the app itself marks it read, so news of
    /// that says nothing about the user having seen it.
    was_open: bool,
}

/// The notification id of a conversation.
fn key(conversation: &str) -> String {
    format!("msg:{conversation}")
}

fn conversation_of<'a>(channel: &'a ChannelId, thread: Option<&'a ThreadId>) -> &'a str {
    thread.map_or(&channel.0, |t| &t.0)
}

fn is_open(chat: &Chat, nav: &Nav, thread: Option<&ThreadId>) -> bool {
    let (Nav::Dm(channel) | Nav::Channel(_, channel)) = nav else {
        return false;
    };
    chat.is_viewing(channel)
        && thread.is_none_or(|t| chat.threads.open.as_ref().is_some_and(|o| &o.id == t))
}

/// One line without direction controls, at most `max` characters.
fn line(text: &str, max: usize) -> String {
    let plain: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect();
    let one = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        return one;
    }
    let cut: String = one.chars().take(max - 3).collect();
    format!("{cut}...")
}

/// "Photo", "2 videos", "3 files": what a message carries besides its text.
fn files_word(files: &[Attachment]) -> String {
    let words: Vec<(&str, &str)> = files
        .iter()
        .map(|f| match f.mime.split('/').next() {
            Some("image") => ("Photo", "photos"),
            Some("video") => ("Video", "videos"),
            Some("audio") => ("Audio", "audio files"),
            _ => ("File", "files"),
        })
        .collect();
    match words.as_slice() {
        [] => String::new(),
        [(one, _)] => (*one).to_owned(),
        [(_, many), rest @ ..] => {
            let same = rest.iter().all(|w| w.1 == *many);
            format!("{} {}", words.len(), if same { many } else { "files" })
        }
    }
}

/// What the message says, as far as this device can read it.
fn said(chat: &Chat, nav: &Nav, m: &Message) -> String {
    if matches!(m.delivery, Delivery::Problem(_)) && m.content == LOCKED_TEXT {
        return "New message".to_owned();
    }
    let what = if m.sticker.is_some() {
        "Sticker".to_owned()
    } else {
        files_word(&m.attachments)
    };
    let text = chat.snippet_in(nav, &m.content);
    [what, text]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(": ")
}

/// "#channel - Community", a DM's name, with a thread's name before it.
fn title(chat: &Chat, nav: &Nav, thread: Option<&ThreadId>) -> String {
    let (place, channel) = match nav {
        Nav::Dm(c) => (chat.dm(c).map(crate::backend::DmChannel::title), c),
        Nav::Channel(g, c) => (
            chat.channel_name(&c.0).map(|name| {
                let community = chat.detail(g).map_or("", |d| d.community.name.as_str());
                format!("#{name} - {community}")
            }),
            c,
        ),
        Nav::Home => return "Harmony".to_owned(),
    };
    let place = place.unwrap_or_else(|| "Harmony".to_owned());
    match thread.and_then(|t| chat.threads.get(channel, t)) {
        Some(t) => format!("{} - {place}", t.name),
        None => place,
    }
}

impl App {
    /// What an event means for the message notifications. Only a live message raises one:
    /// history that is loaded or listed again comes another way.
    pub(super) fn message_notices(&mut self, event: &Event) {
        match event {
            Event::MessageNew(m) => self.notify_message(m),
            Event::ReadElsewhere {
                channel,
                up_to: Some(up_to),
            } => self.read_elsewhere(&channel.0, up_to),
            Event::ThreadRead {
                thread,
                last_read: Some(up_to),
                ..
            } => self.read_elsewhere(&thread.0, up_to),
            _ => {}
        }
    }

    fn notify_message(&mut self, m: &Message) {
        let Some(chat) = &self.chat else {
            return;
        };
        let own = m.author == chat.me.id;
        let Some(nav) = chat.known_nav_of(&m.channel) else {
            if !own && self.notices.waiting.len() < WAITING {
                self.notices.waiting.push(m.clone());
            }
            return;
        };
        let community = match &nav {
            Nav::Channel(g, _) => Some(g.0.as_str()),
            _ => None,
        };
        let thread = m.thread.as_ref();
        let open = is_open(chat, &nav, thread);
        // A thread has no setting of its own: its channel's counts.
        let arrival = Arrival {
            own,
            hidden: chat.by_blocked(m),
            level: chat.notif.level_of(&m.channel.0, community),
            muted: chat.notif.muted_in(&m.channel.0, community, self.now),
            mention: chat.mentions_me(m),
            watching: open && self.focused,
        };
        if !should_notify(arrival) {
            return;
        }
        let id = key(conversation_of(&m.channel, thread));
        let told = self.notices.told.get(&id);
        if told.is_some_and(|(last, _)| last == &m.id) {
            return;
        }
        let now = Instant::now();
        let silent = told.is_some_and(|(_, at)| now.duration_since(*at) < SOUND_GAP);
        let sounded = told.filter(|_| silent).map_or(now, |(_, at)| *at);
        let mut by = line(&chat.author_name(m), NAME);
        if m.webhook.is_some() {
            by.push_str(" (webhook)");
        }
        let body = line(&format!("{by}: {}", said(chat, &nav, m)), BODY);
        let title = line(&title(chat, &nav, thread), TITLE);
        self.notifier.message(&id, &title, &body, silent);
        self.notices
            .told
            .insert(id.clone(), (m.id.clone(), sounded));
        self.notices.shown.insert(
            id,
            Notice {
                nav,
                thread: m.thread.clone(),
                last: m.id.clone(),
                was_open: open,
            },
        );
    }

    /// The conversations or a community came in: what waited for them.
    pub(super) fn notify_waiting(&mut self) {
        for m in std::mem::take(&mut self.notices.waiting) {
            self.notify_message(&m);
        }
    }

    fn withdraw_notice(&mut self, id: &str) {
        if self.notices.shown.remove(id).is_some() {
            self.notifier.withdraw(id);
        }
    }

    fn read_elsewhere(&mut self, conversation: &str, up_to: &MessageId) {
        let id = key(conversation);
        if self
            .notices
            .shown
            .get(&id)
            .is_some_and(|n| !n.was_open && n.last.0 <= up_to.0)
        {
            self.withdraw_notice(&id);
        }
    }

    /// Withdraws the notifications of what is open while the window has the focus.
    pub(super) fn sweep_notices(&mut self) {
        let Some(chat) = self.chat.as_ref().filter(|_| self.focused) else {
            return;
        };
        let seen: Vec<String> = self
            .notices
            .shown
            .iter()
            .filter(|(_, n)| is_open(chat, &n.nav, n.thread.as_ref()))
            .map(|(id, _)| id.clone())
            .collect();
        for id in seen {
            self.withdraw_notice(&id);
        }
    }

    /// The session is over: its notifications go.
    pub(super) fn drop_notices(&mut self) {
        for id in std::mem::take(&mut self.notices).shown.into_keys() {
            self.notifier.withdraw(&id);
        }
    }

    /// A notification was clicked: opens its conversation and brings the window forward.
    pub(super) fn open_notified(&mut self, id: &str) -> Task<Msg> {
        let Some(notice) = self.notices.shown.get(id).cloned() else {
            // A call's, or one already withdrawn.
            return Task::none();
        };
        self.withdraw_notice(id);
        self.settings = None;
        self.moderation = None;
        self.leave_dialog();
        let (open, channel) = match notice.nav {
            Nav::Dm(c) => (Msg::SelectDm(c.clone()), c),
            Nav::Channel(g, c) => (Msg::SelectChannel(g, c.clone()), c),
            Nav::Home => return Task::none(),
        };
        let mut tasks = vec![self.update(open)];
        if let Some(thread) = notice.thread {
            tasks.push(self.update(crate::threads::ThreadMsg::Open(channel, thread).into()));
        }
        // Wayland lets no window take the focus by itself (winit has no way to hand it the
        // notification's activation token): there the taskbar asks for attention.
        tasks.push(iced::window::latest().and_then(|window| {
            Task::batch([
                iced::window::minimize(window, false),
                iced::window::gain_focus(window),
                iced::window::request_user_attention(window, Some(UserAttention::Informational)),
            ])
        }));
        Task::batch(tasks)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::{Backend as _, CommunityId, LoginStatus, UserId};
    use crate::callnotify::{Recording, Seen};
    use crate::mock::MockBackend;
    use crate::notif::{Change, Level, Scope, Setting};

    const DM: &str = "dm-ada";
    const KEY: &str = "msg:dm-ada";

    async fn signed_in() -> (App, Arc<Recording>) {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let user = backend.start_login(None).await.unwrap();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedIn(user))));
        let list = backend.list_communities().await.unwrap();
        let detail = backend.community_detail(list[0].id.clone()).await.unwrap();
        let dms = backend.list_dms().await.unwrap();
        let chat = app.chat.as_mut().unwrap();
        chat.set_communities(list);
        chat.set_detail(detail);
        chat.set_dms(dms);
        let rec = Arc::new(Recording::default());
        app.notifier = rec.clone();
        (app, rec)
    }

    fn message(id: &str, channel: &str, author: &str, content: &str) -> Message {
        Message {
            id: MessageId::new(id),
            channel: ChannelId::new(channel),
            author: UserId::new(author),
            content: content.to_owned(),
            timestamp: 1,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            emoji_pictures: vec![],
            dropped_pictures: vec![],
            delivery: Delivery::Sent,
            device: None,
            sticker: None,
            thread: None,
            webhook: None,
            command: None,
        }
    }

    fn arrives(app: &mut App, m: Message) {
        let _ = app.update(Msg::Event(Event::MessageNew(m)));
    }

    fn from_ada(app: &mut App, id: &str, content: &str) {
        arrives(app, message(id, DM, "u-ada", content));
    }

    fn take(rec: &Recording) -> Vec<Seen> {
        std::mem::take(&mut rec.0.lock().unwrap())
    }

    fn shown(body: &str, silent: bool) -> Seen {
        Seen::Message {
            id: KEY.into(),
            title: "Ada".into(),
            body: format!("Ada: {body}"),
            silent,
        }
    }

    fn open_dm(app: &mut App) {
        let _ = app.update(Msg::SelectDm(ChannelId::new(DM)));
    }

    #[tokio::test]
    async fn a_message_elsewhere_notifies_with_the_text_as_written() {
        let (mut app, rec) = signed_in().await;
        from_ada(&mut app, "m900", "<b>fish</b> & chips");
        assert_eq!(take(&rec), [shown("<b>fish</b> & chips", false)]);
    }

    #[tokio::test]
    async fn the_open_conversation_notifies_only_without_the_focus() {
        let (mut app, rec) = signed_in().await;
        open_dm(&mut app);
        take(&rec);
        from_ada(&mut app, "m900", "one");
        assert_eq!(take(&rec), []);
        let _ = app.update(Msg::WindowFocus(false));
        from_ada(&mut app, "m901", "two");
        assert_eq!(take(&rec), [shown("two", false)]);
        // Our own reading of it says nothing about the user having seen it.
        let _ = app.update(Msg::Event(Event::ReadElsewhere {
            channel: ChannelId::new(DM),
            up_to: Some(MessageId::new("m901")),
        }));
        assert_eq!(take(&rec), []);
        let _ = app.update(Msg::WindowFocus(true));
        assert_eq!(take(&rec), [Seen::Withdraw(KEY.into())]);
    }

    #[tokio::test]
    async fn a_burst_replaces_the_one_notification_and_sounds_once() {
        let (mut app, rec) = signed_in().await;
        from_ada(&mut app, "m900", "one");
        from_ada(&mut app, "m901", "two");
        // The same message again (a resumed connection) says nothing.
        from_ada(&mut app, "m901", "two");
        assert_eq!(take(&rec), [shown("one", false), shown("two", true)]);
    }

    #[tokio::test]
    async fn opening_the_conversation_or_reading_it_elsewhere_withdraws() {
        let (mut app, rec) = signed_in().await;
        from_ada(&mut app, "m900", "one");
        take(&rec);
        open_dm(&mut app);
        assert_eq!(take(&rec), [Seen::Withdraw(KEY.into())]);

        let (mut app, rec) = signed_in().await;
        from_ada(&mut app, "m900", "one");
        take(&rec);
        let read = |up_to: &str| {
            Msg::Event(Event::ReadElsewhere {
                channel: ChannelId::new(DM),
                up_to: Some(MessageId::new(up_to)),
            })
        };
        let _ = app.update(read("m899"));
        assert_eq!(take(&rec), []);
        let _ = app.update(read("m900"));
        assert_eq!(take(&rec), [Seen::Withdraw(KEY.into())]);
    }

    #[tokio::test]
    async fn own_blocked_muted_and_quiet_levels_say_nothing() {
        let (mut app, rec) = signed_in().await;
        let me = app.chat.as_ref().unwrap().me.id.0.clone();
        arrives(&mut app, message("m900", DM, &me, "mine"));
        assert_eq!(take(&rec), []);
        app.chat.as_mut().unwrap().notif.apply(&Change {
            scope: Scope::Channel,
            id: DM.into(),
            setting: Setting {
                level: None,
                muted_until: Some(crate::notif::FOREVER),
            },
        });
        from_ada(&mut app, "m901", "muted");
        assert_eq!(take(&rec), []);
        app.chat.as_mut().unwrap().notif.apply(&Change {
            scope: Scope::Channel,
            id: DM.into(),
            setting: Setting {
                level: Some(Level::None),
                muted_until: None,
            },
        });
        from_ada(&mut app, "m902", "nothing");
        assert_eq!(take(&rec), []);
        app.chat.as_mut().unwrap().notif = crate::notif::Settings::default();
        app.chat
            .as_mut()
            .unwrap()
            .set_block(&UserId::new("u-ada"), true);
        from_ada(&mut app, "m903", "blocked");
        assert_eq!(take(&rec), []);
    }

    /// A channel of the first community that is not the open one.
    fn other_channel(app: &App) -> (CommunityId, ChannelId, String, String) {
        let chat = app.chat.as_ref().unwrap();
        let g = chat.communities[0].id.clone();
        let d = chat.detail(&g).unwrap();
        let open = chat.current_channel();
        let c = d
            .categories
            .iter()
            .flat_map(|c| &c.channels)
            .find(|c| Some(&c.id) != open)
            .unwrap();
        (g, c.id.clone(), c.name.clone(), d.community.name.clone())
    }

    #[tokio::test]
    async fn a_channel_notifies_for_a_mention_and_a_click_opens_it() {
        let (mut app, rec) = signed_in().await;
        let (g, c, name, community) = other_channel(&app);
        let me = app.chat.as_ref().unwrap().me.name.clone();
        arrives(&mut app, message("m900", &c.0, "u-ada", "hello all"));
        assert_eq!(take(&rec), []);
        arrives(
            &mut app,
            message("m901", &c.0, "u-ada", &format!("hi @{me}")),
        );
        let key = format!("msg:{}", c.0);
        match &take(&rec)[..] {
            [
                Seen::Message {
                    id, title, body, ..
                },
            ] => {
                assert_eq!(id, &key);
                assert_eq!(title, &format!("#{name} - {community}"));
                assert!(body.ends_with(&format!("hi @{me}")), "{body}");
            }
            other => panic!("{other:?}"),
        }
        let _ = app.update(Msg::NotificationClicked(key.clone()));
        let chat = app.chat.as_ref().unwrap();
        assert_eq!(chat.current_community(), Some(&g));
        assert_eq!(chat.current_channel(), Some(&c));
        assert_eq!(take(&rec), [Seen::Withdraw(key)]);
    }

    #[tokio::test]
    async fn a_thread_has_a_notification_of_its_own() {
        let (mut app, rec) = signed_in().await;
        let (_, c, _, _) = other_channel(&app);
        let me = app.chat.as_ref().unwrap().me.name.clone();
        let mut m = message("m900", &c.0, "u-ada", &format!("@{me}"));
        m.thread = Some(ThreadId::new("t1"));
        arrives(&mut app, m);
        assert!(
            matches!(&take(&rec)[..], [Seen::Message { id, .. }] if id == "msg:t1"),
            "one for the thread"
        );
    }

    #[tokio::test]
    async fn a_locked_message_does_not_show_the_lock_text() {
        let (mut app, rec) = signed_in().await;
        let mut m = message("m900", DM, "u-ada", crate::backend::LOCKED_TEXT);
        m.delivery = Delivery::Problem("no keys".into());
        arrives(&mut app, m);
        assert_eq!(take(&rec), [shown("New message", false)]);
    }

    #[tokio::test]
    async fn a_long_message_is_cut() {
        let (mut app, rec) = signed_in().await;
        from_ada(&mut app, "m900", &"x".repeat(5000));
        match &take(&rec)[..] {
            [Seen::Message { body, .. }] => assert!(body.chars().count() <= 200, "{body}"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_dm_that_is_not_listed_yet_notifies_when_it_is() {
        let (mut app, rec) = signed_in().await;
        let dms = app
            .chat
            .as_ref()
            .unwrap()
            .listed_dms()
            .cloned()
            .collect::<Vec<_>>();
        app.chat.as_mut().unwrap().set_dms(vec![]);
        from_ada(&mut app, "m900", "first");
        assert_eq!(take(&rec), []);
        let _ = app.update(Msg::DmsLoaded(Ok(dms)));
        assert_eq!(take(&rec), [shown("first", false)]);
    }
}
