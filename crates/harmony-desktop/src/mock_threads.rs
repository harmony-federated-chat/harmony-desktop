// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Demo threads and forum posts for `--mock` (harmony-chat §2.18): a thread in `#general` of
//! the first community and three posts in its forum channel.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::backend::{
    Attachment, BackendError, ChannelId, Delivery, Message, MessageId, MessagePage, Millis,
    OutgoingMessage, Reaction, ThreadEdit, ThreadId, ThreadInfo, UserId, now_ms,
};

type Res<T> = Result<T, BackendError>;

const MIN: Millis = 60_000;

/// (id, channel, name, owner, origin, minutes ago, replies, read)
type Spec<'a> = (
    &'a str,
    &'a ChannelId,
    &'a str,
    &'a str,
    Option<MessageId>,
    Millis,
    &'a [(&'a str, &'a str)],
    bool,
);

/// The channels the demo data lives in.
pub const GENERAL: &str = "g-hq-general";
pub const FORUM: &str = "g-hq-feedback";

struct Inner {
    me: UserId,
    threads: Vec<ThreadInfo>,
    messages: HashMap<ThreadId, Vec<Message>>,
    next: u64,
    outbox: Vec<OutgoingMessage>,
}

pub struct MockThreads {
    inner: Mutex<Inner>,
}

fn message(
    id: &str,
    thread: &ThreadId,
    channel: &ChannelId,
    who: &str,
    text: &str,
    at: Millis,
) -> Message {
    Message {
        dropped_pictures: vec![],
        emoji_pictures: vec![],
        id: MessageId::new(id),
        channel: channel.clone(),
        author: UserId::new(who),
        content: text.to_owned(),
        timestamp: at,
        edited: false,
        reply_to: None,
        reactions: vec![],
        attachments: vec![],
        delivery: Delivery::Sent,
        device: None,
        sticker: None,
        thread: Some(thread.clone()),
        webhook: None,
        command: None,
    }
}

impl MockThreads {
    /// `origin` is the message of `#general` the demo thread started from.
    pub fn new(me: UserId, origin: Option<MessageId>) -> Self {
        let now = now_ms();
        let mut inner = Inner {
            me,
            threads: vec![],
            messages: HashMap::new(),
            next: 1,
            outbox: vec![],
        };
        let general = ChannelId::new(GENERAL);
        let forum = ChannelId::new(FORUM);
        let specs: [Spec<'_>; 4] = [
            (
                "th-1",
                &general,
                "Release planning",
                "u-ada",
                origin,
                12,
                &[
                    ("u-bob", "I can take the changelog."),
                    ("u-ada", "Great. Freeze is on Thursday."),
                    ("u-sam", "Will do the installer smoke test."),
                ],
                false,
            ),
            (
                "th-2",
                &forum,
                "Dark mode contrast in the member list",
                "u-eve",
                None,
                50,
                &[("u-ada", "Thanks, reproduced. Fixing it.")],
                true,
            ),
            (
                "th-3",
                &forum,
                "Could channels have emoji icons?",
                "u-dmitri",
                None,
                300,
                &[
                    ("u-bob", "Would be nice for the sidebar."),
                    ("u-carol", "+1, maybe as a topic prefix."),
                ],
                true,
            ),
            (
                "th-4",
                &forum,
                "Crash when pasting a huge image",
                "u-grace",
                None,
                60 * 30,
                &[],
                true,
            ),
        ];
        for (i, (id, channel, name, owner, origin, ago, replies, read)) in
            specs.into_iter().enumerate()
        {
            let tid = ThreadId::new(id);
            let start = now - ago * MIN;
            let mut msgs = Vec::new();
            let is_post = origin.is_none();
            if is_post {
                msgs.push(message(
                    &format!("{id}-m0"),
                    &tid,
                    channel,
                    owner,
                    "Details: it happens every time I open the app after an update.",
                    start,
                ));
            }
            for (j, (who, text)) in replies.iter().enumerate() {
                let at = start + (j as Millis + 1) * 2 * MIN;
                msgs.push(message(
                    &format!("{id}-m{}", j + 1),
                    &tid,
                    channel,
                    who,
                    text,
                    at,
                ));
            }
            let last = msgs.last().cloned();
            inner.threads.push(ThreadInfo {
                id: tid.clone(),
                channel: channel.clone(),
                name: name.to_owned(),
                owner: UserId::new(owner),
                origin,
                archived: i == 3,
                locked: false,
                auto_archive_minutes: 1440,
                last_activity: last.as_ref().map_or(start, |m| m.timestamp),
                last_message: last.as_ref().map(|m| m.id.clone()),
                message_count: msgs.len() as u64,
                created_at: start,
                last_read: if read { last.map(|m| m.id) } else { None },
                mention_count: 0,
            });
            // The demo thread shows reactions under its messages.
            if id == "th-1" {
                if let Some(m) = msgs.get_mut(1) {
                    m.attachments = vec![Attachment {
                        id: "th-1-img1".into(),
                        name: "plan.png".into(),
                        size: 64_000,
                        mime: "image/png".into(),
                    }];
                    m.reactions = vec![
                        Reaction {
                            pictures: vec![],
                            tag: None,
                            emoji: "\u{1F44D}".into(),
                            users: vec![UserId::new("u-ada"), inner.me.clone()],
                        },
                        Reaction {
                            pictures: vec![],
                            tag: None,
                            emoji: "\u{1F389}".into(),
                            users: vec![UserId::new("u-sam")],
                        },
                    ];
                }
            }
            inner.messages.insert(tid, msgs);
        }
        Self {
            inner: Mutex::new(inner),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes a message of any thread; false if there is none with that id.
    pub fn change_message(&self, id: &MessageId, f: impl FnOnce(&mut Message)) -> bool {
        let mut s = self.lock();
        let found = s.messages.values_mut().flatten().find(|m| &m.id == id);
        found.map(f).is_some()
    }

    /// Removes a message of any thread.
    pub fn remove_message(&self, id: &MessageId) {
        for v in self.lock().messages.values_mut() {
            v.retain(|m| &m.id != id);
        }
    }

    /// One page of the channel's threads, newest activity first, older than `before`.
    pub fn list_page(&self, channel: &ChannelId, before: Option<Millis>) -> Vec<ThreadInfo> {
        let mut v = self.list(channel);
        v.retain(|t| before.is_none_or(|b| t.last_activity < b));
        v.truncate(crate::threads::PAGE_SIZE);
        v
    }

    pub fn list(&self, channel: &ChannelId) -> Vec<ThreadInfo> {
        let mut v: Vec<ThreadInfo> = self
            .lock()
            .threads
            .iter()
            .filter(|t| &t.channel == channel)
            .cloned()
            .collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.last_activity));
        v
    }

    pub fn start(
        &self,
        channel: &ChannelId,
        origin: Option<MessageId>,
        name: &str,
        first: Option<&str>,
    ) -> Res<ThreadInfo> {
        let name = name.trim();
        if name.is_empty() {
            return Err(BackendError("Give the thread a name.".into()));
        }
        let mut s = self.lock();
        s.next += 1;
        let tid = ThreadId::new(format!("th-new{}", s.next));
        let now = now_ms();
        let mut info = ThreadInfo {
            id: tid.clone(),
            channel: channel.clone(),
            name: name.to_owned(),
            owner: s.me.clone(),
            origin,
            archived: false,
            locked: false,
            auto_archive_minutes: 1440,
            last_activity: now,
            last_message: None,
            message_count: 0,
            created_at: now,
            last_read: None,
            mention_count: 0,
        };
        let mut msgs = vec![];
        if let Some(text) = first {
            let m = message(&format!("{}-m0", tid.0), &tid, channel, &s.me.0, text, now);
            info.last_message = Some(m.id.clone());
            info.last_read = Some(m.id.clone());
            info.message_count = 1;
            msgs.push(m);
        }
        s.threads.push(info.clone());
        s.messages.insert(tid, msgs);
        Ok(info)
    }

    pub fn page(&self, thread: &ThreadId) -> MessagePage {
        MessagePage {
            messages: self
                .lock()
                .messages
                .get(thread)
                .cloned()
                .unwrap_or_default(),
            has_more: false,
        }
    }

    /// Demo receipts: some members stopped at the last message, a few at the one before.
    pub fn positions(&self, thread: &ThreadId) -> Vec<crate::backend::ReadReceipt> {
        let s = self.lock();
        let all = s.messages.get(thread).map_or(&[][..], Vec::as_slice);
        let mut out = Vec::new();
        for (i, (who, back)) in [("u-bob", 0), ("u-carol", 0), ("u-eve", 1), ("u-grace", 1)]
            .into_iter()
            .enumerate()
        {
            if let Some(m) = all.len().checked_sub(back + 1).and_then(|k| all.get(k)) {
                out.push(crate::backend::ReadReceipt {
                    user: UserId::new(who),
                    up_to: m.id.clone(),
                    at: Some(m.timestamp + 30_000 * (i64::try_from(i).unwrap_or(0) + 1)),
                });
            }
        }
        out
    }

    /// What the host was sent into threads, oldest first (for tests).
    #[cfg(test)]
    pub fn outbox(&self) -> Vec<OutgoingMessage> {
        self.lock().outbox.clone()
    }

    pub fn send(&self, thread: &ThreadId, out: OutgoingMessage) -> Res<Message> {
        let text = out.content.as_str();
        let mut s = self.lock();
        let me = s.me.0.clone();
        let now = now_ms();
        let n = s.messages.get(thread).map_or(0, Vec::len);
        let t = s
            .threads
            .iter_mut()
            .find(|t| &t.id == thread)
            .ok_or_else(|| BackendError("Thread not found.".into()))?;
        if t.locked {
            return Err(BackendError("This thread is locked.".into()));
        }
        let mut m = message(
            &format!("{}-s{n}", thread.0),
            thread,
            &t.channel,
            &me,
            text,
            now,
        );
        m.attachments.clone_from(&out.attachments);
        m.command.clone_from(&out.command);
        t.archived = false;
        t.last_activity = now;
        t.last_message = Some(m.id.clone());
        t.last_read = Some(m.id.clone());
        t.message_count += 1;
        s.messages
            .entry(thread.clone())
            .or_default()
            .push(m.clone());
        s.outbox.push(out);
        Ok(m)
    }

    pub fn update(&self, thread: &ThreadId, edit: &ThreadEdit) -> Res<ThreadInfo> {
        let mut s = self.lock();
        let t = s
            .threads
            .iter_mut()
            .find(|t| &t.id == thread)
            .ok_or_else(|| BackendError("Thread not found.".into()))?;
        if let Some(n) = &edit.name {
            t.name.clone_from(n);
        }
        if let Some(a) = edit.archived {
            t.archived = a;
            if !a {
                t.last_activity = now_ms();
            }
        }
        if let Some(l) = edit.locked {
            t.locked = l;
        }
        Ok(t.clone())
    }

    pub fn delete(&self, thread: &ThreadId) {
        let mut s = self.lock();
        s.threads.retain(|t| &t.id != thread);
        s.messages.remove(thread);
    }

    pub fn mark_read(&self, thread: &ThreadId, up_to: &MessageId) {
        if let Some(t) = self.lock().threads.iter_mut().find(|t| &t.id == thread) {
            t.last_read = Some(up_to.clone());
        }
    }
}
