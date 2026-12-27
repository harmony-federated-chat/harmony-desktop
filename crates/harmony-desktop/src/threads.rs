// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Threads, forum posts and announcement channels (harmony-chat §2.18): what the client knows
//! about the threads of the channels looked at, and the open thread's messages.

use std::collections::HashMap;

use iced::Task;

use crate::app::{App, Msg};
use crate::backend::{
    ChannelId, DeviceMark, Message, MessageId, MessagePage, Millis, OutgoingMessage, ThreadEdit,
    ThreadId, ThreadInfo, UserId,
};
use crate::refresh::{Part, Refresh};
use crate::state::Effect;
use crate::state::Field;
use crate::state::Toggled;

type Res<T> = Result<T, crate::backend::BackendError>;

/// A thread to mark read: its channel, the thread and the newest message.
pub type Mark = (ChannelId, ThreadId, MessageId);

/// How many threads the host sends per page (spec §5.17); a full page means there may be more.
pub const PAGE_SIZE: usize = 50;

/// Whether `me` may rename, archive or delete a thread: its owner, or `MANAGE_THREADS`.
pub fn can_edit_thread(owner: &UserId, me: &UserId, manage: bool) -> bool {
    manage || owner == me
}

/// The edit that renames a thread to `typed`: trimmed, 1 to 100 characters, and changed.
pub fn rename_edit(current: &str, typed: &str) -> Option<ThreadEdit> {
    let name = typed.trim();
    let n = name.chars().count();
    ((1..=100).contains(&n) && name != current).then(|| ThreadEdit {
        name: Some(name.to_owned()),
        ..ThreadEdit::default()
    })
}

/// The thread shown in the panel, with its messages (oldest first).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenThread {
    pub channel: ChannelId,
    pub id: ThreadId,
    pub messages: Vec<Message>,
    pub loaded: bool,
    /// It is being loaded again after a break.
    pub refresh: Option<Refresh>,
    /// The message a jump landed on, and when its highlight ends.
    pub highlight: Option<(MessageId, Millis)>,
}

impl OpenThread {
    fn touch(&mut self, id: &MessageId) {
        let shown = self.messages.iter().any(|m| &m.id == id);
        if let Some(r) = &mut self.refresh {
            r.changed(id, shown);
        }
    }
}

/// The id of the open thread's panel, to find it under dragged files.
pub const PANEL: &str = "thread-panel";

/// The threads known per channel, and the open one.
#[derive(Debug, Default)]
pub struct Threads {
    by_channel: HashMap<ChannelId, Vec<ThreadInfo>>,
    /// Per channel: the `before` cursor of the next page, when the last page was full.
    cursor: HashMap<ChannelId, Millis>,
    pub open: Option<OpenThread>,
}

impl Threads {
    /// Replaces the list of a channel with what the host sent (read positions included).
    pub fn set_list(&mut self, channel: &ChannelId, list: Vec<ThreadInfo>) {
        self.set_cursor(channel, &list);
        self.by_channel.insert(channel.clone(), list);
    }

    fn set_cursor(&mut self, channel: &ChannelId, page: &[ThreadInfo]) {
        let oldest = page.iter().map(|t| t.last_activity).min();
        match oldest {
            Some(at) if page.len() >= PAGE_SIZE => self.cursor.insert(channel.clone(), at),
            _ => self.cursor.remove(channel),
        };
    }

    /// The channels whose threads were listed.
    pub fn listed_channels(&self) -> impl Iterator<Item = &ChannelId> {
        self.by_channel.keys()
    }

    /// Adds an older page to the list (no duplicates) and moves the cursor.
    pub fn append(&mut self, channel: &ChannelId, page: Vec<ThreadInfo>) {
        self.set_cursor(channel, &page);
        let list = self.by_channel.entry(channel.clone()).or_default();
        for t in page {
            if !list.iter().any(|x| x.id == t.id) {
                list.push(t);
            }
        }
    }

    /// The `before` of the next page of the channel's threads; `None` when all are loaded.
    pub fn next_cursor(&self, channel: &ChannelId) -> Option<Millis> {
        self.cursor.get(channel).copied()
    }

    /// Adds or replaces one thread, read position included (an answer of the host).
    pub fn upsert(&mut self, info: ThreadInfo) {
        let list = self.by_channel.entry(info.channel.clone()).or_default();
        match list.iter_mut().find(|t| t.id == info.id) {
            Some(old) => *old = info,
            None => list.push(info),
        }
    }

    /// A thread event: the read position is not in it, so what is known stays.
    pub fn upsert_event(&mut self, mut info: ThreadInfo) {
        if let Some(old) = self.get(&info.channel, &info.id) {
            info.last_read.clone_from(&old.last_read);
            info.mention_count = old.mention_count;
        }
        self.upsert(info);
    }

    pub fn remove(&mut self, channel: &ChannelId, id: &ThreadId) {
        if let Some(list) = self.by_channel.get_mut(channel) {
            list.retain(|t| &t.id != id);
        }
        if self.open.as_ref().is_some_and(|o| &o.id == id) {
            self.open = None;
        }
    }

    /// The threads of a channel, newest activity first.
    pub fn of(&self, channel: &ChannelId) -> Vec<&ThreadInfo> {
        let mut v: Vec<&ThreadInfo> = self.by_channel.get(channel).into_iter().flatten().collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.last_activity));
        v
    }

    /// Threads not archived, by a member or by inactivity.
    pub fn active(&self, channel: &ChannelId, now: Millis) -> Vec<&ThreadInfo> {
        let mut v = self.of(channel);
        v.retain(|t| !t.is_archived(now));
        v
    }

    pub fn archived(&self, channel: &ChannelId, now: Millis) -> Vec<&ThreadInfo> {
        let mut v = self.of(channel);
        v.retain(|t| t.is_archived(now));
        v
    }

    pub fn get(&self, channel: &ChannelId, id: &ThreadId) -> Option<&ThreadInfo> {
        self.by_channel.get(channel)?.iter().find(|t| &t.id == id)
    }

    /// The thread started from a message.
    pub fn of_message(&self, channel: &ChannelId, id: &MessageId) -> Option<&ThreadInfo> {
        self.by_channel
            .get(channel)?
            .iter()
            .find(|t| t.origin.as_ref() == Some(id))
    }

    /// How many threads of the channel have unread messages.
    pub fn unread_in(&self, channel: &ChannelId) -> usize {
        self.of(channel).iter().filter(|t| t.is_unread()).count()
    }

    pub fn open(&mut self, channel: &ChannelId, id: &ThreadId) {
        self.open = Some(OpenThread {
            channel: channel.clone(),
            id: id.clone(),
            messages: vec![],
            loaded: false,
            refresh: None,
            highlight: None,
        });
    }

    /// The open thread's messages are about to be loaded again.
    pub fn begin_reload(&mut self) {
        if let Some(o) = &mut self.open
            && o.loaded
            && o.refresh.is_none()
        {
            o.refresh = Some(Refresh::of(&o.messages));
        }
    }

    /// Highlights a message of the open thread; `false` if it is not there.
    pub fn jump_to(&mut self, thread: &ThreadId, id: &MessageId, now: Millis) -> bool {
        let Some(open) = self.open.as_mut().filter(|o| &o.id == thread) else {
            return false;
        };
        let there = open.messages.iter().any(|m| &m.id == id);
        if there {
            open.highlight = Some((id.clone(), now + crate::state::HIGHLIGHT_MS));
        }
        there
    }

    pub fn close(&mut self) {
        self.open = None;
    }

    pub fn open_info(&self) -> Option<&ThreadInfo> {
        let o = self.open.as_ref()?;
        self.get(&o.channel, &o.id)
    }

    fn info_mut(&mut self, id: &ThreadId) -> Option<&mut ThreadInfo> {
        self.by_channel.values_mut().flatten().find(|t| &t.id == id)
    }

    /// The messages of the open thread (the host sends them oldest first). Returns the newest
    /// one to mark read, if the thread has unread messages.
    pub fn on_page(&mut self, id: &ThreadId, page: MessagePage) -> Option<Mark> {
        let open = self.open.as_mut().filter(|o| &o.id == id)?;
        if let Some(refresh) = open.refresh.take() {
            // Listed again after a break: what was deleted meanwhile goes.
            open.messages = refresh.merge(std::mem::take(&mut open.messages), page);
        } else {
            let mut messages = page.messages;
            // Messages that arrived while the page was loading are kept.
            for m in std::mem::take(&mut open.messages) {
                if !messages.iter().any(|x| x.id == m.id) {
                    messages.push(m);
                }
            }
            messages.sort_by_key(|m| (m.timestamp, m.id.clone()));
            open.messages = messages;
        }
        open.loaded = true;
        let channel = open.channel.clone();
        let last = open.messages.last()?.id.clone();
        let info = self.info_mut(id)?;
        if info.last_read.as_ref() == Some(&last) {
            return None;
        }
        info.last_read = Some(last.clone());
        info.mention_count = 0;
        Some((channel, id.clone(), last))
    }

    /// A message of a thread arrived (or was sent here). Returns the message to mark read on
    /// the host, if the thread is open or it is our own (else the next list load shows it unread).
    /// `quiet`: from a blocked person, so a thread that was read stays read.
    pub fn on_message(&mut self, m: Message, me: &UserId, quiet: bool) -> Option<Mark> {
        let id = m.thread.clone()?;
        let is_open = self.open.as_ref().is_some_and(|o| o.id == id);
        if let Some(open) = self.open.as_mut().filter(|o| o.id == id) {
            if open.messages.iter().any(|x| x.id == m.id) {
                return None;
            }
            open.messages.push(m.clone());
        }
        let mine = &m.author == me;
        let info = self.info_mut(&id)?;
        let stays_read = quiet && !info.is_unread();
        if info.last_message.as_ref() != Some(&m.id) {
            info.message_count += 1;
        }
        info.last_activity = info.last_activity.max(m.timestamp);
        info.last_message = Some(m.id.clone());
        if mine || is_open {
            info.last_read = Some(m.id.clone());
            info.mention_count = 0;
        } else if stays_read {
            info.last_read = Some(m.id.clone());
        }
        (is_open || mine).then_some((m.channel, id, m.id))
    }

    pub fn set_read(&mut self, id: &ThreadId, last_read: Option<MessageId>, mentions: u64) {
        if let Some(t) = self.info_mut(id) {
            t.last_read = last_read;
            t.mention_count = mentions;
        }
    }

    pub fn edit(&mut self, id: &MessageId, content: &str) {
        if let Some(o) = &mut self.open {
            o.touch(id);
        }
        if let Some(m) = self
            .open
            .as_mut()
            .and_then(|o| o.messages.iter_mut().find(|m| &m.id == id))
        {
            content.clone_into(&mut m.content);
            m.edited = true;
        }
    }

    pub fn mark_device(&mut self, id: &MessageId, device: Option<DeviceMark>) {
        if let Some(o) = &mut self.open {
            if let Some(r) = &mut o.refresh {
                r.marked(id);
            }
            if let Some(m) = o.messages.iter_mut().find(|m| &m.id == id) {
                m.device = device;
            }
        }
    }

    /// A message of the open thread.
    pub fn message(&self, id: &MessageId) -> Option<&Message> {
        self.open.as_ref()?.messages.iter().find(|m| &m.id == id)
    }

    /// Applies a reaction change to a message of the open thread; idempotent.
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

    /// The same for the reaction `tag`, with the pictures that came with the change.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_tagged(
        &mut self,
        id: &MessageId,
        emoji: &str,
        tag: Option<&str>,
        pictures: &[crate::backend::Picture],
        user: &UserId,
        added: bool,
        me: &UserId,
    ) -> bool {
        if let Some(o) = &mut self.open {
            let shown = o.messages.iter().any(|m| &m.id == id);
            if let Some(r) = &mut o.refresh {
                r.reacted(id, shown);
            }
        }
        self.open
            .as_mut()
            .and_then(|o| o.messages.iter_mut().find(|m| &m.id == id))
            .is_some_and(|m| {
                crate::state::apply_reaction_to(m, emoji, tag, pictures, user, added, me)
            })
    }

    /// Toggles `user`'s reaction on a message of the open thread. `None` if it is not there.
    pub fn toggle_reaction(
        &mut self,
        id: &MessageId,
        emoji: &str,
        user: &UserId,
    ) -> Option<Toggled> {
        let done = crate::state::toggled(self.message(id)?, emoji, user);
        let tag = done.tag.as_deref();
        self.apply_tagged(id, &done.emoji, tag, &[], user, done.added, user);
        Some(done)
    }

    /// The pictures of an edited message.
    pub fn set_pictures(&mut self, id: &MessageId, pictures: &[crate::backend::Expression]) {
        let shown = self.open.as_mut();
        if let Some(m) = shown.and_then(|o| o.messages.iter_mut().find(|m| &m.id == id)) {
            m.emoji_pictures = pictures.to_vec();
        }
    }

    /// Replaces a reaction's users with the full list fetched from the host.
    pub fn set_reactors(&mut self, id: &MessageId, key: &str, users: Vec<UserId>) {
        if let Some(r) = self
            .open
            .as_mut()
            .and_then(|o| o.messages.iter_mut().find(|m| &m.id == id))
            .and_then(|m| {
                m.reactions
                    .iter_mut()
                    .find(|r| r.key() == key || r.emoji == key)
            })
            .filter(|_| !users.is_empty())
        {
            r.users = users;
        }
    }

    pub fn delete_message(&mut self, id: &MessageId) {
        if let Some(o) = &mut self.open {
            if let Some(r) = &mut o.refresh {
                r.removed(id);
            }
            o.messages.retain(|m| &m.id != id);
        }
    }
}

/// The panel beside the conversation: the open thread, or the list of the channel's threads.
#[derive(Debug, Default)]
pub struct ThreadUi {
    /// The list includes archived threads.
    pub show_archived: bool,
    /// What is typed in the thread's composer.
    pub draft: iced::widget::text_editor::Content,
    /// The `@name` or `/command` suggestions of the thread composer.
    pub mention: Option<crate::app::MentionPopup>,
    /// The message being edited in the panel, with the text so far.
    pub edit: Option<(MessageId, String)>,
    /// The new name being typed for the open thread.
    pub rename: Option<String>,
    /// Files picked or dropped for the next thread message (the channel's are `App::attachments`).
    pub attachments: Vec<crate::backend::Attachment>,
    /// The last message that was not sent: sending the same again keeps its name, so that a
    /// lost answer does not post it twice.
    pub failed: Option<(ThreadId, OutgoingMessage)>,
    /// The name of the last own message that showed up: it was sent, whatever the answer says.
    pub arrived: Option<MessageId>,
    /// Files still being read for the thread composer.
    pub uploading: usize,
    /// The thread the files are for, once one was attached.
    pub files_of: Option<ThreadId>,
    /// Counts the times the files were dropped: an upload begun before is for nobody.
    pub files_run: u64,
    /// The pointer is over the panel, so a dropped file belongs to the thread.
    pub hover: bool,
}

impl ThreadUi {
    /// The box was emptied: what is typed next is another message.
    fn forget_emptied(&mut self) {
        if self.draft.text().trim().is_empty() && self.attachments.is_empty() {
            self.failed = None;
        }
    }
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum ThreadMsg {
    /// The threads of a channel.
    Listed(ChannelId, Res<Vec<ThreadInfo>>),
    /// "Load more" at the end of a channel's list.
    More(ChannelId),
    /// An older page of a channel's threads.
    Page(ChannelId, Res<Vec<ThreadInfo>>),
    /// The open thread, reopened by going back or forward.
    Reopen(ChannelId, ThreadId),
    RenameStart,
    RenameDraft(String),
    RenameSave,
    RenameCancel,
    Open(ChannelId, ThreadId),
    /// The messages of a thread.
    Loaded(ThreadId, Res<MessagePage>),
    /// Where the others stopped reading it (read receipts).
    Positions(ThreadId, Res<Vec<crate::backend::ReadReceipt>>),
    /// An edit or cursor move in the thread composer.
    Compose(iced::widget::text_editor::Action),
    /// A formatting shortcut of the thread composer.
    Format(crate::compose_keys::Fmt),
    /// A row of the thread composer's suggestions.
    MentionPick(usize),
    MentionStep(isize),
    /// Escape in the thread composer: closes the suggestions.
    Cancel,
    /// The text of the message being edited in the panel.
    EditDraft(String),
    EditSave,
    EditCancel,
    /// Arrow up in the thread's empty message field.
    EditLast,
    Send,
    Sent(Res<Message>),
    /// A message was not sent: the thread, the message and why.
    SendFailed(ThreadId, Box<OutgoingMessage>, String),
    /// The pointer entered or left the panel.
    Hover(bool),
    /// The paperclip in the thread composer.
    Pick,
    /// Files chosen in the dialog that was opened from this thread.
    Picked(
        ThreadId,
        Result<crate::picker::Picked, crate::picker::PickError>,
    ),
    /// A file has been read, for the box as it was in this [`ThreadUi::files_run`].
    Uploaded(u64, Res<crate::backend::Attachment>),
    RemoveFile(usize),
    /// The header's "Threads" button: opens, expands or closes the thread lane.
    ToggleList,
    /// The "All threads" link of an open thread: back to the list, the lane stays.
    ShowList,
    ToggleArchived,
    /// Archive (`true`) or unarchive the open thread.
    Archive(bool),
    Lock(bool),
    /// Asks to confirm deleting the open thread.
    Delete,
    /// Deletes the open thread (confirmed).
    DeleteNow,
    Updated(Res<ThreadInfo>),
    Deleted(ChannelId, ThreadId, Res<()>),
    /// The kind chosen in the new-channel dialog: 0 text, 1 announcement, 2 forum.
    ChannelKind(u8),
}

impl From<ThreadMsg> for Msg {
    fn from(m: ThreadMsg) -> Self {
        Self::Thread(m)
    }
}

impl App {
    pub(crate) fn update_thread(&mut self, msg: ThreadMsg) -> Task<Msg> {
        use ThreadMsg as T;
        let msg = match msg {
            // For a box that was left, also by signing out.
            T::Uploaded(run, r) if run != self.thread_ui.files_run => {
                if let Ok(a) = r {
                    self.backend.forget_upload(&a);
                }
                return Task::none();
            }
            msg => msg,
        };
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        match msg {
            T::Listed(channel, result) => {
                // A channel the account cannot list threads of just has none to show.
                let part = Part::Threads(channel.clone());
                match result {
                    Ok(list) => {
                        chat.threads.set_list(&channel, list);
                        self.retries.ok(&part);
                    }
                    // A list that was there is to be brought up to date: try again.
                    Err(_) if chat.threads.listed_channels().any(|c| c == &channel) => {
                        self.retries.failed(part, crate::backend::now_ms());
                    }
                    Err(_) => {}
                }
            }
            T::More(channel) => {
                let Some(before) = chat.threads.next_cursor(&channel) else {
                    return Task::none();
                };
                let ch = channel.clone();
                return self.call(
                    move |b| Box::pin(async move { b.threads(ch, Some(before)).await }),
                    move |r| T::Page(channel.clone(), r).into(),
                );
            }
            T::Page(channel, result) => match result {
                Ok(page) => chat.threads.append(&channel, page),
                Err(e) => self.toast(e.0),
            },
            T::RenameStart => {
                self.thread_ui.rename = chat.threads.open_info().map(|t| t.name.clone());
            }
            T::RenameDraft(s) => {
                if let Some(r) = &mut self.thread_ui.rename {
                    *r = s;
                }
            }
            T::RenameCancel => self.thread_ui.rename = None,
            T::RenameSave => {
                let Some(typed) = self.thread_ui.rename.take() else {
                    return Task::none();
                };
                let Some(edit) = chat
                    .threads
                    .open_info()
                    .and_then(|t| rename_edit(&t.name, &typed))
                else {
                    return Task::none();
                };
                return self.edit_open_thread(edit);
            }
            T::Open(channel, id) => {
                chat.visit(|chat| {
                    chat.threads.open(&channel, &id);
                    vec![]
                });
                return self.show_thread(channel, id);
            }
            // Back or forward to a thread: the state is open already, the panel needs its messages.
            T::Reopen(channel, id) => return self.show_thread(channel, id),
            T::EditDraft(s) => {
                if let Some((_, text)) = &mut self.thread_ui.edit {
                    *text = s;
                }
            }
            T::EditCancel => self.thread_ui.edit = None,
            T::EditLast => {
                if self.thread_ui.edit.is_some()
                    || !crate::compose_keys::is_empty(&self.thread_ui.draft)
                    || !self.thread_ui.attachments.is_empty()
                    || self.thread_ui.uploading > 0
                {
                    return Task::none();
                }
                let open = chat.threads.open.as_ref();
                let last = open
                    .and_then(|o| crate::compose_keys::last_own_to_edit(&o.messages, &chat.me.id));
                if let Some(m) = last {
                    let (id, content) = (m.id.clone(), m.content.clone());
                    let nav = chat.nav_of(&m.channel);
                    self.thread_ui.edit = Some((id, chat.edit_text_in(&nav, &content)));
                    chat.keep_picks(&nav, Field::ThreadEdit, &content);
                    return Task::batch([
                        iced::widget::operation::focus("thread-edit"),
                        iced::widget::operation::move_cursor_to_end("thread-edit"),
                    ]);
                }
            }
            T::EditSave => {
                let Some((id, text)) = self.thread_ui.edit.take() else {
                    return Task::none();
                };
                let Some(channel) = chat.threads.open.as_ref().map(|o| o.channel.clone()) else {
                    return Task::none();
                };
                let content = chat
                    .resolve_edit(&channel, Field::ThreadEdit, text.trim())
                    .text;
                if content.is_empty() || chat.threads.message(&id).is_none() {
                    return Task::none();
                }
                return self.dispatch_edit(channel, id, content);
            }
            T::Positions(id, result) => {
                if let Ok(list) = result {
                    chat.set_thread_receipts(&id, list);
                }
            }
            T::Loaded(id, result) => match result {
                Ok(page) => {
                    if let Some(o) = &chat.threads.open {
                        let part = Part::Thread(o.channel.clone(), id.clone());
                        self.retries.ok(&part);
                    }
                    let mark = chat.threads.on_page(&id, page);
                    let read = self.run_effects(
                        mark.into_iter()
                            .map(|(channel, thread, up_to)| Effect::MarkThreadRead {
                                channel,
                                thread,
                                up_to,
                            })
                            .collect(),
                    );
                    return Task::batch([read, self.fetch_previews()]);
                }
                Err(e) => {
                    // A load again after a break is tried until it works.
                    let again = chat
                        .threads
                        .open
                        .as_ref()
                        .filter(|o| o.id == id && o.refresh.is_some())
                        .map(|o| Part::Thread(o.channel.clone(), id.clone()));
                    match again {
                        Some(part) => self.load_failed(part, Some(e.0)),
                        None => self.toast(e.0),
                    }
                }
            },
            T::Compose(action) => {
                let clicked = matches!(action, iced::widget::text_editor::Action::Click(_));
                self.thread_ui.draft.perform(action);
                self.thread_ui.forget_emptied();
                self.thread_ui.mention =
                    crate::compose_keys::mention_popup(chat, &self.thread_ui.draft);
                if clicked {
                    // Focus this box only (see the main composer).
                    return iced::widget::operation::focus("thread-composer");
                }
            }
            T::Format(f) => crate::compose_keys::apply(&mut self.thread_ui.draft, f),
            T::MentionStep(d) => {
                if let Some(pop) = &mut self.thread_ui.mention {
                    crate::compose_keys::step_selection(pop, d);
                }
            }
            T::MentionPick(i) => {
                let Some(pop) = self.thread_ui.mention.take() else {
                    return Task::none();
                };
                let nav = chat.threads.open.as_ref().map(|o| chat.nav_of(&o.channel));
                if let Some(nav) = nav {
                    let draft = &self.thread_ui.draft;
                    let (before, after) = crate::compose_keys::around_completion(draft, &pop);
                    chat.note_pick(&nav, Field::Thread, (&before, &after), &pop, i);
                }
                if crate::compose_keys::complete_mention(&mut self.thread_ui.draft, &pop, i) {
                    return iced::widget::operation::focus("thread-composer");
                }
            }
            T::Cancel => {
                if self.thread_ui.mention.take().is_none() {
                    self.emoji_picker = None;
                }
            }
            T::Send => {
                if self.thread_ui.uploading > 0 {
                    return Task::none();
                }
                let text = self.thread_ui.draft.text();
                if let Some(chat) = &self.chat
                    && let Some(open) = &chat.threads.open
                    && chat.needs_usable(&open.channel, &text)
                {
                    let channel = open.channel.clone();
                    let resume = crate::expressions::Resume {
                        from: crate::expressions::SendFrom::Thread,
                        text,
                    };
                    return self.ask_usable(channel, Some(resume));
                }
                let Some((id, out)) = self.thread_outgoing() else {
                    return Task::none();
                };
                // Kept again if this try fails; after it, the same text is another message.
                self.thread_ui.failed = None;
                self.thread_ui.draft = iced::widget::text_editor::Content::new();
                self.thread_ui.mention = None;
                self.thread_ui.attachments.clear();
                let (thread, sent) = (id.clone(), out.clone());
                return self.call(
                    move |b| Box::pin(async move { b.send_thread_message(id, out).await }),
                    move |r| match r {
                        Ok(m) => T::Sent(Ok(m)).into(),
                        Err(e) => T::SendFailed(thread.clone(), Box::new(sent.clone()), e.0).into(),
                    },
                );
            }
            T::SendFailed(_, out, _) if self.thread_ui.arrived.as_ref() == Some(&out.client_id) => {
            }
            T::SendFailed(thread, out, why) => {
                // Given back, unless something else was begun meanwhile.
                if chat.threads.open.as_ref().is_some_and(|o| o.id == thread)
                    && self.thread_ui.draft.text().trim().is_empty()
                    && self.thread_ui.attachments.is_empty()
                {
                    let nav = chat.nav_of(&out.channel);
                    chat.keep_picks(&nav, Field::Thread, &out.content);
                    let text = chat.edit_text_in(&nav, &out.content);
                    self.thread_ui.draft = iced::widget::text_editor::Content::with_text(&text);
                    self.thread_ui.attachments.clone_from(&out.attachments);
                    self.thread_ui.files_of = Some(thread.clone());
                }
                self.thread_ui.failed = Some((thread, *out));
                self.toast(why);
            }
            T::Hover(on) => self.thread_ui.hover = on,
            T::Pick => {
                let picker = std::sync::Arc::clone(&self.picker);
                let (attached, uploading) =
                    (self.thread_ui.attachments.len(), self.thread_ui.uploading);
                let Some(id) = chat.threads.open.as_ref().map(|o| o.id.clone()) else {
                    return Task::none();
                };
                let Some(limits) = self.chat.as_ref().map(|c| self.limits_at(&c.nav)) else {
                    return Task::none();
                };
                return Task::perform(
                    async move {
                        crate::picker::choose_attachments(&*picker, attached, uploading, limits)
                            .await
                    },
                    move |r| T::Picked(id.clone(), r).into(),
                );
            }
            // Another thread was opened while the dialog was up.
            T::Picked(id, _) if chat.threads.open.as_ref().is_none_or(|o| o.id != id) => {}
            T::Picked(_, result) => match result {
                Ok(picked) => {
                    for problem in picked.problems {
                        self.toast(problem);
                    }
                    return self.attach_thread_paths(picked.accepted);
                }
                Err(e) => self.toast(e.to_string()),
            },
            T::Uploaded(_, r) => {
                self.thread_ui.uploading = self.thread_ui.uploading.saturating_sub(1);
                match r {
                    Ok(a) => self.thread_ui.attachments.push(a),
                    Err(e) => self.toast(format!("Upload failed: {e}")),
                }
            }
            T::RemoveFile(i) => {
                if i < self.thread_ui.attachments.len() {
                    let removed = self.thread_ui.attachments.remove(i);
                    self.backend.forget_upload(&removed);
                }
                self.thread_ui.forget_emptied();
            }
            T::Sent(result) => match result {
                Ok(m) => {
                    let me = chat.me.id.clone();
                    let dropped = m.dropped_pictures.clone();
                    let mark = chat.threads.on_message(m, &me, false);
                    let read = self.run_effects(
                        mark.into_iter()
                            .map(|(channel, thread, up_to)| Effect::MarkThreadRead {
                                channel,
                                thread,
                                up_to,
                            })
                            .collect(),
                    );
                    self.note_dropped(&dropped);
                    return Task::batch([read, self.fetch_previews()]);
                }
                Err(e) => self.toast(e.0),
            },
            T::ToggleList => {
                self.toggle_lane(crate::lanes::Lane::Threads);
                let listing = self.lanes.is_open(crate::lanes::Lane::Threads);
                if listing
                    && let Some(c) = self
                        .chat
                        .as_ref()
                        .and_then(|c| c.current_channel().cloned())
                {
                    return self.run_effects(vec![Effect::LoadThreads(c)]);
                }
            }
            T::ShowList => {
                chat.visit(|chat| {
                    chat.threads.close();
                    vec![]
                });
                self.thread_ui.edit = None;
                self.thread_ui.rename = None;
                self.lanes.open(crate::lanes::Lane::Threads);
            }
            T::ToggleArchived => self.thread_ui.show_archived = !self.thread_ui.show_archived,
            T::Archive(on) => {
                return self.edit_open_thread(ThreadEdit {
                    archived: Some(on),
                    ..ThreadEdit::default()
                });
            }
            T::Lock(on) => {
                return self.edit_open_thread(ThreadEdit {
                    locked: Some(on),
                    ..ThreadEdit::default()
                });
            }
            T::Delete => {
                if chat.threads.open.is_some() {
                    self.dialog = Some(crate::app::Dialog::Confirm(
                        crate::app::Confirm::DeleteThread,
                        crate::app::Form::default(),
                    ));
                }
            }
            T::DeleteNow => {
                let Some(open) = &chat.threads.open else {
                    return Task::none();
                };
                let (channel, id) = (open.channel.clone(), open.id.clone());
                let (c2, t2) = (channel.clone(), id.clone());
                return self.call(
                    move |b| Box::pin(async move { b.delete_thread(channel, id).await }),
                    move |r| T::Deleted(c2.clone(), t2.clone(), r).into(),
                );
            }
            T::Updated(result) => match result {
                Ok(info) => chat.threads.upsert_event(info),
                Err(e) => self.toast(e.0),
            },
            T::Deleted(channel, id, result) => match result {
                Ok(()) => chat.threads.remove(&channel, &id),
                Err(e) => self.toast(e.0),
            },
            T::ChannelKind(k) => {
                if let Some(crate::app::Dialog::NewChannel(_, f)) = &mut self.dialog {
                    f.kind = k;
                }
            }
        }
        Task::none()
    }

    /// Empties the box of the files that wait in it, and of those on their way.
    fn drop_thread_files(&mut self) {
        for dropped in std::mem::take(&mut self.thread_ui.attachments) {
            self.backend.forget_upload(&dropped);
        }
        self.thread_ui.uploading = 0;
        self.thread_ui.files_of = None;
        self.thread_ui.files_run += 1;
    }

    /// After every message: files wait only as long as their thread is open.
    pub(crate) fn sync_thread_files(&mut self) {
        let ui = &self.thread_ui;
        if ui.attachments.is_empty() && ui.uploading == 0 {
            return;
        }
        let open = self.chat.as_ref().and_then(|c| c.threads.open.as_ref());
        if open.is_none_or(|o| ui.files_of.as_ref().is_some_and(|id| *id != o.id)) {
            self.drop_thread_files();
        }
    }

    /// Resets the panel's inputs and loads the open thread's messages and read positions.
    fn show_thread(&mut self, channel: ChannelId, id: ThreadId) -> Task<Msg> {
        use ThreadMsg as T;
        self.thread_ui.rename = None;
        self.drop_thread_files();
        self.thread_ui.draft = iced::widget::text_editor::Content::new();
        self.thread_ui.mention = None;
        self.thread_ui.edit = None;
        self.lanes.open(crate::lanes::Lane::Threads);
        let (tid, pid) = (id.clone(), id.clone());
        let (pchannel, pthread) = (channel.clone(), id.clone());
        Task::batch([
            self.call(
                move |b| Box::pin(async move { b.thread_messages(channel, id, None).await }),
                move |r| T::Loaded(tid.clone(), r).into(),
            ),
            // Receipts are a nicety: a failure shows nothing.
            self.call(
                move |b| Box::pin(async move { b.thread_read_positions(pchannel, pthread).await }),
                move |r| T::Positions(pid.clone(), r).into(),
            ),
        ])
    }

    /// The own message `name` showed up. If it was given up as not sent, it was sent after all,
    /// and its text leaves the box unless it was changed.
    pub(crate) fn thread_echo(&mut self, name: &MessageId) {
        self.thread_ui.arrived = Some(name.clone());
        let Some((thread, out)) = self.thread_ui.failed.take_if(|f| f.1.client_id == *name) else {
            return;
        };
        let Some(chat) = &self.chat else {
            return;
        };
        if chat.threads.open.as_ref().is_some_and(|o| o.id == thread)
            && self.thread_ui.draft.text().trim()
                == chat
                    .edit_text_in(&chat.nav_of(&out.channel), &out.content)
                    .trim()
            && (self.thread_ui.attachments.iter().map(|a| &a.id))
                .eq(out.attachments.iter().map(|a| &a.id))
        {
            self.thread_ui.draft = iced::widget::text_editor::Content::new();
            self.thread_ui.attachments.clear();
        }
    }

    /// What the thread composer holds, as a message to send.
    fn thread_outgoing(&mut self) -> Option<(ThreadId, OutgoingMessage)> {
        let chat = self.chat.as_ref()?;
        let open = chat.threads.open.as_ref()?;
        // Mentions, hints and a command are resolved as for a channel message.
        let mut out = chat.thread_message(
            &open.channel,
            &self.thread_ui.draft.text(),
            self.thread_ui.attachments.clone(),
        )?;
        let same_files = |a: &[crate::backend::Attachment], b: &[crate::backend::Attachment]| {
            a.iter().map(|a| &a.id).eq(b.iter().map(|b| &b.id))
        };
        if let Some((thread, before)) = &self.thread_ui.failed
            && *thread == open.id
            && before.content == out.content
            && same_files(&before.attachments, &out.attachments)
        {
            out.client_id = before.client_id.clone();
        }
        Some((open.id.clone(), out))
    }

    fn edit_open_thread(&mut self, edit: ThreadEdit) -> Task<Msg> {
        let Some(open) = self.chat.as_ref().and_then(|c| c.threads.open.as_ref()) else {
            return Task::none();
        };
        let (channel, id) = (open.channel.clone(), open.id.clone());
        self.call(
            move |b| Box::pin(async move { b.update_thread(channel, id, edit).await }),
            |r| ThreadMsg::Updated(r).into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Delivery;

    const MIN: Millis = 60_000;

    fn ch() -> ChannelId {
        ChannelId::new("c1")
    }

    fn info(id: &str, activity: Millis) -> ThreadInfo {
        ThreadInfo {
            id: ThreadId::new(id),
            channel: ch(),
            name: id.to_owned(),
            owner: UserId::new("u-ada"),
            origin: Some(MessageId::new(format!("o-{id}"))),
            archived: false,
            locked: false,
            auto_archive_minutes: 60,
            last_activity: activity,
            last_message: None,
            message_count: 0,
            created_at: activity,
            last_read: None,
            mention_count: 0,
        }
    }

    fn msg(id: &str, thread: &str, who: &str, at: Millis) -> Message {
        Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id: MessageId::new(id),
            channel: ch(),
            author: UserId::new(who),
            content: id.to_owned(),
            timestamp: at,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            delivery: Delivery::Sent,
            device: None,
            sticker: None,
            thread: Some(ThreadId::new(thread)),
            webhook: None,
            command: None,
        }
    }

    #[test]
    fn auto_archive_is_derived_from_inactivity() {
        let t = info("t", 0);
        assert!(!t.is_archived(59 * MIN));
        assert!(t.is_archived(61 * MIN));
        let mut set = Threads::default();
        set.set_list(&ch(), vec![t, info("fresh", 60 * MIN)]);
        let now = 90 * MIN;
        assert_eq!(set.active(&ch(), now).len(), 1);
        assert_eq!(set.archived(&ch(), now)[0].id, ThreadId::new("t"));
    }

    #[test]
    fn archived_by_a_member_counts_even_when_recent() {
        let mut t = info("t", 100 * MIN);
        t.archived = true;
        let mut set = Threads::default();
        set.upsert(t);
        assert!(set.active(&ch(), 101 * MIN).is_empty());
        assert_eq!(set.archived(&ch(), 101 * MIN).len(), 1);
    }

    #[test]
    fn the_list_follows_events() {
        let mut set = Threads::default();
        set.set_list(&ch(), vec![info("a", 10), info("b", 20)]);
        assert_eq!(set.of(&ch())[0].id, ThreadId::new("b"));
        // Created, renamed and removed.
        set.upsert_event(info("c", 30));
        assert_eq!(set.of(&ch()).len(), 3);
        let mut renamed = info("c", 30);
        renamed.name = "New name".into();
        set.upsert_event(renamed);
        assert_eq!(set.of(&ch()).len(), 3);
        assert_eq!(
            set.get(&ch(), &ThreadId::new("c")).unwrap().name,
            "New name"
        );
        set.remove(&ch(), &ThreadId::new("c"));
        assert_eq!(set.of(&ch()).len(), 2);
        assert_eq!(
            set.of_message(&ch(), &MessageId::new("o-a")).unwrap().id,
            ThreadId::new("a")
        );
    }

    #[test]
    fn an_event_keeps_the_read_position() {
        let mut set = Threads::default();
        let mut known = info("a", 10);
        known.last_message = Some(MessageId::new("m1"));
        known.last_read = Some(MessageId::new("m1"));
        set.set_list(&ch(), vec![known]);
        let mut event = info("a", 20);
        event.last_message = Some(MessageId::new("m1"));
        set.upsert_event(event);
        assert!(!set.get(&ch(), &ThreadId::new("a")).unwrap().is_unread());
    }

    #[test]
    fn a_thread_message_updates_the_thread_and_marks_it_unread() {
        let mut set = Threads::default();
        set.set_list(&ch(), vec![info("a", 10)]);
        let me = UserId::new("u-me");
        assert!(
            set.on_message(msg("m1", "a", "u-ada", 50), &me, false)
                .is_none()
        );
        let t = set.get(&ch(), &ThreadId::new("a")).unwrap();
        assert_eq!(t.message_count, 1);
        assert_eq!(t.last_activity, 50);
        assert!(t.is_unread());
        assert_eq!(set.unread_in(&ch()), 1);
        // Nothing was added to an open thread that is not this one.
        assert!(set.open.is_none());
    }

    #[test]
    fn an_open_thread_takes_the_message_and_is_read() {
        let mut set = Threads::default();
        set.set_list(&ch(), vec![info("a", 10)]);
        set.open(&ch(), &ThreadId::new("a"));
        let me = UserId::new("u-me");
        let mark = set.on_message(msg("m1", "a", "u-ada", 50), &me, false);
        assert_eq!(mark, Some((ch(), ThreadId::new("a"), MessageId::new("m1"))));
        assert_eq!(set.open.as_ref().unwrap().messages.len(), 1);
        assert!(!set.get(&ch(), &ThreadId::new("a")).unwrap().is_unread());
        // The same message again (the answer of a send, then the event) counts once.
        set.on_message(msg("m1", "a", "u-ada", 50), &me, false);
        assert_eq!(set.open.as_ref().unwrap().messages.len(), 1);
        assert_eq!(
            set.get(&ch(), &ThreadId::new("a")).unwrap().message_count,
            1
        );
    }

    #[test]
    fn a_blocked_reply_leaves_a_read_thread_without_a_dot() {
        let me = UserId::new("u-me");
        let mut set = Threads::default();
        set.upsert_event(ThreadInfo {
            last_message: Some(MessageId::new("m0")),
            last_read: Some(MessageId::new("m0")),
            ..info("a", 10)
        });
        set.on_message(msg("m1", "a", "u-ada", 50), &me, true);
        assert_eq!(set.unread_in(&ch()), 0);
        set.on_message(msg("m2", "a", "u-ada", 60), &me, false);
        assert_eq!(set.unread_in(&ch()), 1);
    }

    #[test]
    fn my_own_message_is_not_unread_and_the_host_is_told() {
        let mut set = Threads::default();
        set.set_list(&ch(), vec![info("a", 10)]);
        let me = UserId::new("u-me");
        // The host must learn it too, or the next list load shows it unread again.
        assert_eq!(
            set.on_message(msg("m1", "a", "u-me", 50), &me, false),
            Some((ch(), ThreadId::new("a"), MessageId::new("m1")))
        );
        assert!(!set.get(&ch(), &ThreadId::new("a")).unwrap().is_unread());
    }

    #[test]
    fn read_state_events_clear_the_dot() {
        let mut set = Threads::default();
        let me = UserId::new("u-me");
        set.set_list(&ch(), vec![info("a", 10)]);
        set.on_message(msg("m1", "a", "u-ada", 50), &me, false);
        set.set_read(&ThreadId::new("a"), Some(MessageId::new("m1")), 0);
        assert_eq!(set.unread_in(&ch()), 0);
    }

    #[test]
    fn edits_and_deletes_reach_the_open_thread() {
        let mut set = Threads::default();
        set.set_list(&ch(), vec![info("a", 10)]);
        set.open(&ch(), &ThreadId::new("a"));
        set.on_page(
            &ThreadId::new("a"),
            MessagePage {
                messages: vec![msg("m1", "a", "u-ada", 1), msg("m2", "a", "u-ada", 2)],
                has_more: false,
            },
        );
        set.edit(&MessageId::new("m1"), "changed");
        set.delete_message(&MessageId::new("m2"));
        let open = set.open.as_ref().unwrap();
        assert!(open.loaded);
        assert_eq!(open.messages.len(), 1);
        assert_eq!(open.messages[0].content, "changed");
    }

    #[test]
    fn deleting_the_open_thread_closes_it() {
        let mut set = Threads::default();
        set.set_list(&ch(), vec![info("a", 10)]);
        set.open(&ch(), &ThreadId::new("a"));
        set.remove(&ch(), &ThreadId::new("a"));
        assert!(set.open.is_none());
    }

    fn open_with_two() -> Threads {
        let mut set = Threads::default();
        set.set_list(&ch(), vec![info("a", 10)]);
        set.open(&ch(), &ThreadId::new("a"));
        set.on_page(
            &ThreadId::new("a"),
            MessagePage {
                messages: vec![msg("m1", "a", "u-ada", 1), msg("m2", "a", "u-ada", 2)],
                has_more: false,
            },
        );
        set
    }

    #[test]
    fn reactions_reach_the_open_thread_and_toggle() {
        let mut set = open_with_two();
        let (m1, ada, me) = (
            MessageId::new("m1"),
            UserId::new("u-ada"),
            UserId::new("me"),
        );
        assert!(set.apply_reaction(&m1, "x", &ada, true));
        // Idempotent, as in the timeline.
        assert!(!set.apply_reaction(&m1, "x", &ada, true));
        assert_eq!(
            set.toggle_reaction(&m1, "x", &me).map(|t| t.added),
            Some(true)
        );
        let reactions = &set.message(&m1).unwrap().reactions;
        assert_eq!(reactions[0].users, [ada.clone(), me.clone()]);
        assert_eq!(
            set.toggle_reaction(&m1, "x", &me).map(|t| t.added),
            Some(false)
        );
        assert!(set.apply_reaction(&m1, "x", &ada, false));
        assert!(set.message(&m1).unwrap().reactions.is_empty());
        assert_eq!(set.toggle_reaction(&MessageId::new("nope"), "x", &me), None);
    }

    fn app_with(chat: crate::state::Chat) -> App {
        let (mut app, _) = App::boot(
            std::sync::Arc::new(crate::mock::MockBackend::new()),
            std::sync::Arc::new(crate::picker::FixedPicker::default()),
        );
        app.chat = Some(chat);
        app
    }

    fn app_with_thread() -> App {
        let mut chat = crate::state::Chat::new(crate::backend::User {
            id: UserId::new("me"),
            name: "me".into(),
            handle: "me@x.org".into(),
            presence: crate::backend::Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        });
        chat.threads = open_with_two();
        chat.threads.open.as_mut().unwrap().messages[0].author = UserId::new("me");
        app_with(chat)
    }

    fn thread_msg_content(app: &App, id: &str) -> Option<String> {
        let open = app.chat.as_ref()?.threads.open.as_ref()?;
        open.messages
            .iter()
            .find(|m| m.id.0 == id)
            .map(|m| m.content.clone())
    }

    #[test]
    fn editing_a_thread_message_in_the_panel() {
        let mut app = app_with_thread();
        let _ = app.update(Msg::Edit(MessageId::new("m1")));
        assert_eq!(
            app.thread_ui.edit,
            Some((MessageId::new("m1"), "m1".to_owned()))
        );
        let _ = app.update(ThreadMsg::EditDraft("better".into()).into());
        let _ = app.update(ThreadMsg::EditSave.into());
        assert!(app.thread_ui.edit.is_none());
        assert_eq!(thread_msg_content(&app, "m1").as_deref(), Some("better"));
    }

    #[test]
    fn arrow_up_in_the_thread_field_edits_ones_last_thread_message() {
        let mut app = app_with_thread();
        let _ = app.update(ThreadMsg::EditLast.into());
        assert_eq!(
            app.thread_ui.edit,
            Some((MessageId::new("m1"), "m1".to_owned()))
        );
        let _ = app.update(Msg::Escape);
        assert!(app.thread_ui.edit.is_none());
    }

    #[test]
    fn escape_cancels_a_thread_edit_and_an_empty_one_saves_nothing() {
        let mut app = app_with_thread();
        let _ = app.update(Msg::Edit(MessageId::new("m1")));
        let _ = app.update(ThreadMsg::EditDraft("zzz".into()).into());
        let _ = app.update(Msg::Escape);
        assert!(app.thread_ui.edit.is_none());
        assert_eq!(thread_msg_content(&app, "m1").as_deref(), Some("m1"));
        let _ = app.update(Msg::Edit(MessageId::new("m1")));
        let _ = app.update(ThreadMsg::EditDraft("  ".into()).into());
        let _ = app.update(ThreadMsg::EditSave.into());
        assert_eq!(thread_msg_content(&app, "m1").as_deref(), Some("m1"));
    }

    #[test]
    fn reacting_and_deleting_in_a_thread_go_through_the_usual_messages() {
        let mut app = app_with_thread();
        let _ = app.update(Msg::React(MessageId::new("m2"), "x".into()));
        let open = app.chat.as_ref().unwrap().threads.open.as_ref().unwrap();
        assert_eq!(open.messages[1].reactions[0].users, [UserId::new("me")]);
        let _ = app.update(Msg::Delete(MessageId::new("m1")));
        // Deleting asks first; the message stays until confirmed.
        assert_eq!(thread_msg_content(&app, "m1").as_deref(), Some("m1"));
        assert!(matches!(
            app.dialog,
            Some(crate::app::Dialog::Confirm(
                crate::app::Confirm::DeleteMessage(_),
                _
            ))
        ));
        let _ = app.update(Msg::DialogSubmit);
        assert!(app.dialog.is_none());
        assert_eq!(thread_msg_content(&app, "m1"), None);
        // With Shift held, it goes at once.
        let _ = app.update(Msg::Modifiers {
            ctrl: false,
            shift: true,
        });
        let _ = app.update(Msg::Delete(MessageId::new("m2")));
        assert!(app.dialog.is_none());
        assert_eq!(thread_msg_content(&app, "m2"), None);
    }

    #[test]
    fn deleting_a_thread_asks_first() {
        let mut app = app_with_thread();
        let _ = app.update(ThreadMsg::Delete.into());
        // Nothing is gone yet: a confirmation is open.
        assert!(matches!(
            app.dialog,
            Some(crate::app::Dialog::Confirm(
                crate::app::Confirm::DeleteThread,
                _
            ))
        ));
        assert!(app.chat.as_ref().unwrap().threads.open.is_some());
        // Cancelling keeps the thread.
        let _ = app.update(Msg::CloseDialog);
        assert!(app.dialog.is_none());
        assert!(app.chat.as_ref().unwrap().threads.open.is_some());
        // Confirming closes the dialog and deletes it.
        let _ = app.update(ThreadMsg::Delete.into());
        let _ = app.update(Msg::DialogSubmit);
        assert!(app.dialog.is_none());
    }

    // ---- rename ----

    #[test]
    fn owner_or_manager_may_edit_a_thread() {
        let (owner, other) = (UserId::new("a"), UserId::new("b"));
        assert!(can_edit_thread(&owner, &owner, false));
        assert!(can_edit_thread(&owner, &other, true));
        assert!(!can_edit_thread(&owner, &other, false));
    }

    #[test]
    fn a_rename_is_trimmed_changed_and_at_most_100_characters() {
        let name = |e: Option<ThreadEdit>| e.and_then(|e| e.name);
        assert_eq!(name(rename_edit("old", "  new  ")).as_deref(), Some("new"));
        assert!(rename_edit("old", "   ").is_none());
        assert!(rename_edit("old", "old ").is_none());
        assert!(rename_edit("old", &"x".repeat(101)).is_none());
        assert!(rename_edit("old", &"x".repeat(100)).is_some());
        let e = rename_edit("old", "new").unwrap();
        assert_eq!((e.archived, e.locked), (None, None));
    }

    #[test]
    fn a_rename_event_changes_the_name_and_keeps_the_read_position() {
        let mut set = Threads::default();
        let mut t = info("a", 10);
        t.last_read = Some(MessageId::new("m1"));
        set.set_list(&ch(), vec![t]);
        let mut renamed = info("a", 10);
        renamed.name = "better".into();
        set.upsert_event(renamed);
        let got = set.get(&ch(), &ThreadId::new("a")).unwrap();
        assert_eq!(got.name, "better");
        assert_eq!(got.last_read, Some(MessageId::new("m1")));
    }

    #[test]
    fn renaming_in_the_panel() {
        let mut app = app_with_thread();
        let t = ThreadId::new("t1");
        let _ = app.update(ThreadMsg::RenameStart.into());
        let name = app
            .chat
            .as_ref()
            .unwrap()
            .threads
            .open_info()
            .map(|i| i.name.clone());
        assert_eq!(app.thread_ui.rename, name);
        let _ = app.update(ThreadMsg::RenameDraft("fresh".into()).into());
        assert_eq!(app.thread_ui.rename.as_deref(), Some("fresh"));
        let _ = app.update(ThreadMsg::RenameSave.into());
        assert!(app.thread_ui.rename.is_none());
        let _ = app.update(ThreadMsg::RenameStart.into());
        let _ = app.update(ThreadMsg::RenameCancel.into());
        assert!(app.thread_ui.rename.is_none());
        let _ = t;
    }

    // ---- attachments ----

    fn file(name: &str) -> crate::backend::Attachment {
        crate::backend::Attachment {
            id: String::new(),
            name: name.into(),
            size: 10,
            mime: "image/png".into(),
        }
    }

    fn app_in_main() -> App {
        let mut app = app_with_thread();
        app.screen = crate::app::Screen::Main;
        app
    }

    #[test]
    fn a_drop_on_the_hovered_thread_panel_goes_to_the_thread() {
        let mut app = app_in_main();
        let _ = app.update(ThreadMsg::Hover(true).into());
        let _ = app.update(Msg::FileDropped("/tmp/a.png".into()));
        assert_eq!((app.thread_ui.uploading, app.uploading), (1, 0));
    }

    #[test]
    fn a_drop_elsewhere_goes_to_the_channel() {
        let mut app = app_in_main();
        let _ = app.update(Msg::FileDropped("/tmp/a.png".into()));
        assert_eq!((app.thread_ui.uploading, app.uploading), (0, 1));
        // Hovering with no thread open does not count.
        app.chat.as_mut().unwrap().threads.close();
        let _ = app.update(ThreadMsg::Hover(true).into());
        let _ = app.update(Msg::FileDropped("/tmp/b.png".into()));
        assert_eq!((app.thread_ui.uploading, app.uploading), (0, 2));
    }

    #[test]
    fn uploaded_files_wait_in_the_thread_not_the_channel_and_can_be_removed() {
        let mut app = app_in_main();
        app.thread_ui.uploading = 2;
        let _ = app.update(ThreadMsg::Uploaded(0, Ok(file("a.png"))).into());
        let _ = app.update(ThreadMsg::Uploaded(0, Ok(file("b.png"))).into());
        assert_eq!(app.thread_ui.uploading, 0);
        assert_eq!(app.thread_ui.attachments.len(), 2);
        assert!(app.attachments.is_empty());
        let _ = app.update(ThreadMsg::RemoveFile(0).into());
        assert_eq!(app.thread_ui.attachments[0].name, "b.png");
        // A failed upload shows a toast and adds nothing.
        app.thread_ui.uploading = 1;
        let _ = app
            .update(ThreadMsg::Uploaded(0, Err(crate::backend::BackendError("big".into()))).into());
        assert_eq!(app.thread_ui.attachments.len(), 1);
    }

    fn path(name: &str) -> std::path::PathBuf {
        std::path::Path::new("/tmp").join(name)
    }

    /// An open thread with a file, and another on its way.
    fn app_with_files() -> App {
        let mut app = app_in_main();
        let _ = app.attach_thread_paths(vec![path("a"), path("b")]);
        let _ = app.update(ThreadMsg::Uploaded(0, Ok(file("a.png"))).into());
        let ui = &app.thread_ui;
        assert_eq!((ui.attachments.len(), ui.uploading), (1, 1));
        app
    }

    fn files(app: &App) -> (usize, usize) {
        (app.thread_ui.attachments.len(), app.thread_ui.uploading)
    }

    fn late(app: &mut App) {
        let _ = app.update(ThreadMsg::Uploaded(0, Ok(file("b.png"))).into());
    }

    #[test]
    fn files_do_not_follow_to_another_thread() {
        let mut app = app_with_files();
        let _ = app.update(ThreadMsg::Open(ch(), ThreadId::new("other")).into());
        assert_eq!(files(&app), (0, 0));
        // One of the new thread waits while the old one's upload comes in.
        let _ = app.attach_thread_paths(vec![path("c")]);
        late(&mut app);
        assert_eq!(files(&app), (0, 1));
        let picked = |name: &str| crate::picker::Picked {
            accepted: vec![name.into()],
            problems: vec![],
        };
        let old = open_with_two().open.unwrap().id;
        let _ = app.update(ThreadMsg::Picked(old, Ok(picked("/tmp/d"))).into());
        assert_eq!(files(&app), (0, 1), "chosen for the thread before");
        let _ = app.update(ThreadMsg::Picked("other".into(), Ok(picked("/tmp/d"))).into());
        assert_eq!(files(&app), (0, 2));
    }

    #[test]
    fn files_go_when_the_thread_is_left_in_any_way() {
        let leave: [fn(&mut App); 4] = [
            |app| {
                let _ = app.update(ThreadMsg::ShowList.into());
            },
            // Back or forward opens the other thread before the panel hears of it.
            |app| {
                let threads = &mut app.chat.as_mut().unwrap().threads;
                threads.open(&ch(), &ThreadId::new("other"));
                let _ = app.update(Msg::Tick);
            },
            |app| {
                let _ = app.update(Msg::SignedOut);
            },
            |app| {
                let me = app.chat.as_ref().unwrap().me.clone();
                let _ = app.update(Msg::LoggedIn(Ok(me)));
            },
        ];
        for (i, leave) in leave.into_iter().enumerate() {
            let mut app = app_with_files();
            leave(&mut app);
            assert_eq!(files(&app), (0, 0), "way {i}");
            late(&mut app);
            assert_eq!(files(&app), (0, 0), "late, way {i}");
        }
    }

    #[test]
    fn a_send_carries_the_files_and_clears_them() {
        let mut app = app_in_main();
        app.thread_ui.attachments = vec![file("a.png")];
        app.attachments = vec![file("channel.png")];
        let _ = app.update(ThreadMsg::Send.into());
        assert!(app.thread_ui.attachments.is_empty(), "taken by the send");
        assert_eq!(app.attachments.len(), 1, "the channel's files stay");
        // While one is still uploading, nothing is sent.
        app.thread_ui.attachments = vec![file("b.png")];
        app.thread_ui.uploading = 1;
        let _ = app.update(ThreadMsg::Send.into());
        assert_eq!(app.thread_ui.attachments.len(), 1);
    }

    /// M11: after a lost answer the same message is sent under the same name.
    #[test]
    fn a_thread_message_sent_again_keeps_its_name() {
        let mut app = app_in_main();
        type_into(&mut app, "hello");
        let (thread, out) = app.thread_outgoing().unwrap();
        assert!(
            out.client_id.0.starts_with(crate::backend::LOCAL_ID),
            "a name"
        );
        let _ = app.update(ThreadMsg::Send.into());
        assert_eq!(app.thread_ui.draft.text().trim(), "");
        let failed = ThreadMsg::SendFailed(thread, Box::new(out.clone()), "lost".into());
        let _ = app.update(failed.into());
        assert_eq!(app.thread_ui.draft.text().trim(), "hello", "given back");
        let (_, again) = app.thread_outgoing().unwrap();
        assert_eq!(again.client_id, out.client_id);
        type_into(&mut app, " there");
        let (_, other) = app.thread_outgoing().unwrap();
        assert_ne!(
            other.client_id, out.client_id,
            "another text, another message"
        );
    }

    /// The own message shows up after all, or the box is emptied: the same text typed later is a
    /// new message.
    #[test]
    fn a_name_is_forgotten_with_its_message() {
        let mut app = app_in_main();
        let lost = |app: &mut App| {
            type_into(app, "ok");
            let (thread, out) = app.thread_outgoing().unwrap();
            let _ = app.update(ThreadMsg::Send.into());
            let name = out.client_id.clone();
            let failed = ThreadMsg::SendFailed(thread, Box::new(out), "lost".into());
            let _ = app.update(failed.into());
            name
        };
        let echo = |app: &mut App, client_id| {
            let _ = app.update(Msg::Event(crate::backend::Event::MessageEcho {
                channel: ch(),
                client_id,
            }));
        };
        let name = lost(&mut app);
        echo(&mut app, name);
        assert!(app.thread_ui.failed.is_none());
        assert_eq!(
            app.thread_ui.draft.text().trim(),
            "",
            "nothing left to send"
        );

        // Changed text stays.
        let name = lost(&mut app);
        app.thread_ui.draft = iced::widget::text_editor::Content::with_text("ok, more");
        echo(&mut app, name);
        assert_eq!(app.thread_ui.draft.text().trim(), "ok, more");

        // It may show up before the answer is given up.
        app.thread_ui.draft = iced::widget::text_editor::Content::new();
        type_into(&mut app, "ok");
        let (thread, out) = app.thread_outgoing().unwrap();
        let _ = app.update(ThreadMsg::Send.into());
        echo(&mut app, out.client_id.clone());
        let failed = ThreadMsg::SendFailed(thread, Box::new(out), "lost".into());
        let _ = app.update(failed.into());
        assert!(app.thread_ui.failed.is_none());
        assert_eq!(app.thread_ui.draft.text().trim(), "");

        lost(&mut app);
        use iced::widget::text_editor::{Action, Edit};
        for action in [Action::SelectAll, Action::Edit(Edit::Delete)] {
            let _ = app.update(ThreadMsg::Compose(action).into());
        }
        assert!(app.thread_ui.failed.is_none());
    }

    #[test]
    fn a_post_sent_again_keeps_its_name() {
        use crate::app::{Dialog, Form};
        let mut app = app_in_main();
        app.dialog = Some(Dialog::NewPost(
            ch(),
            Form {
                a: "Title".into(),
                b: "Text".into(),
                ..Form::default()
            },
        ));
        let posted = |app: &mut App| {
            let _ = app.update(Msg::DialogSubmit);
            let Some(Dialog::NewPost(_, f)) = &mut app.dialog else {
                panic!("the dialog stays");
            };
            let name = f.post_name.clone().expect("a name").1;
            f.busy = false;
            name
        };
        let first = posted(&mut app);
        assert_eq!(posted(&mut app), first);
        if let Some(Dialog::NewPost(_, f)) = &mut app.dialog {
            f.b = "Other text".into();
        }
        assert_ne!(posted(&mut app), first);
    }

    #[tokio::test]
    async fn the_mock_thread_keeps_the_attachment() {
        use crate::backend::Backend;
        let mock = crate::mock::MockBackend::new();
        let m = mock
            .send_thread_message(
                ThreadId::new("th-1"),
                crate::backend::OutgoingMessage {
                    channel: ChannelId::new("c1"),
                    client_id: MessageId::new("x"),
                    content: String::new(),
                    reply_to: None,
                    attachments: vec![file("a.png")],
                    mentions: vec![],
                    roles: vec![],
                    everyone: false,
                    command: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(m.attachments[0].name, "a.png");
    }

    // ---- mentions, commands, escape ----

    #[test]
    fn a_thread_send_carries_the_mention_hints_to_the_backend() {
        let mut app = app_in_main();
        app.chat
            .as_mut()
            .unwrap()
            .threads
            .open
            .as_mut()
            .unwrap()
            .channel = ch();
        type_into(&mut app, "@everyone look");
        let out = app
            .chat
            .as_ref()
            .unwrap()
            .thread_message(&ch(), &app.thread_ui.draft.text(), vec![])
            .unwrap();
        assert!(out.everyone, "the hint list is built as for channels");
        assert_eq!(out.content, "@everyone look");
    }

    #[tokio::test]
    async fn the_mock_gets_hints_and_commands_in_the_thread() {
        use crate::backend::{Backend, CommandUseInfo, OutgoingMessage};
        let mock = crate::mock::MockBackend::new();
        let out = OutgoingMessage {
            channel: ChannelId::new("c1"),
            client_id: MessageId::new("x"),
            content: "/poll q:a".into(),
            reply_to: None,
            attachments: vec![],
            mentions: vec![UserId::new("u-ada")],
            roles: vec![],
            everyone: true,
            command: Some(CommandUseInfo {
                bot: UserId::new("u-bot"),
                name: "poll".into(),
                options: vec![],
            }),
        };
        let m = mock
            .send_thread_message(ThreadId::new("th-1"), out)
            .await
            .unwrap();
        assert_eq!(m.command.as_ref().map(|c| c.name.as_str()), Some("poll"));
        let sent = mock.thread_outbox();
        assert_eq!(sent[0].mentions, vec![UserId::new("u-ada")]);
        assert!(sent[0].everyone);
    }

    #[test]
    fn escape_closes_the_thread_popup_before_anything_else() {
        let mut app = app_in_main();
        app.thread_ui.mention = Some(crate::app::MentionPopup {
            query: String::new(),
            candidates: vec![],
            commands: vec![],
            emoji: vec![],
            selected: 0,
        });
        app.emoji_picker = Some(crate::expressions::Picker {
            target: crate::expressions::PickTarget::Thread,
            tab: crate::expressions::PickTab::Emoji,
            query: String::new(),
        });
        let _ = app.update(Msg::Escape);
        assert!(app.thread_ui.mention.is_none());
        assert!(app.emoji_picker.is_some(), "one thing per press");
        let _ = app.update(Msg::Escape);
        assert!(app.emoji_picker.is_none());
    }

    // ---- the composer ----

    fn key(named: iced::keyboard::key::Named, shift: bool) -> iced::widget::text_editor::KeyPress {
        use iced::keyboard::{Key, Modifiers, key::Physical};
        iced::widget::text_editor::KeyPress {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified),
            modifiers: if shift {
                Modifiers::SHIFT
            } else {
                Modifiers::empty()
            },
            text: None,
            status: iced::widget::text_editor::Status::Focused { is_hovered: false },
        }
    }

    fn thread_keys() -> crate::compose_keys::Keys {
        crate::compose_keys::Keys {
            submit: ThreadMsg::Send.into(),
            pick: |i| ThreadMsg::MentionPick(i).into(),
            step: |d| ThreadMsg::MentionStep(d).into(),
            format: |f| ThreadMsg::Format(f).into(),
            cancel: ThreadMsg::Cancel.into(),
            paste: ThreadMsg::Cancel.into(),
            edit_last: ThreadMsg::EditLast.into(),
            empty: false,
            selected: false,
            blocked: false,
        }
    }

    #[test]
    fn an_unfocused_composer_ignores_keys() {
        // iced asks every text editor in the window about a key press, focused or not: an
        // unfocused composer must not send (it would take Enter from the focused one).
        use iced::keyboard::key::Named;
        let keys = thread_keys();
        let mut kp = key(Named::Enter, false);
        kp.status = iced::widget::text_editor::Status::Active;
        assert!(crate::compose_keys::binding(kp.clone(), None, &keys).is_none());
        assert!(crate::compose_keys::binding(kp, Some(0), &keys).is_none());
    }

    #[test]
    fn enter_sends_and_shift_enter_breaks_the_line() {
        use iced::keyboard::key::Named;
        use iced::widget::text_editor::Binding;
        let keys = thread_keys();
        let enter = crate::compose_keys::binding(key(Named::Enter, false), None, &keys);
        assert!(matches!(
            enter,
            Some(Binding::Custom(Msg::Thread(ThreadMsg::Send)))
        ));
        let shift = crate::compose_keys::binding(key(Named::Enter, true), None, &keys);
        assert!(matches!(shift, Some(Binding::Enter)));
        // With suggestions open, Enter picks the selected row.
        let pick = crate::compose_keys::binding(key(Named::Enter, false), Some(2), &keys);
        assert!(matches!(
            pick,
            Some(Binding::Custom(Msg::Thread(ThreadMsg::MentionPick(2))))
        ));
    }

    fn type_into(app: &mut App, text: &str) {
        let _ = app.update(
            ThreadMsg::Compose(iced::widget::text_editor::Action::Edit(
                iced::widget::text_editor::Edit::Paste(std::sync::Arc::new(text.to_owned())),
            ))
            .into(),
        );
    }

    /// The app keeps the typed text while the `:name` popup is open (the first screenshots of the
    /// popup showed an empty box: only a painting quirk of an unfocused editor, the state is fine).
    #[test]
    fn the_draft_stays_while_the_emoji_popup_is_open() {
        let mut app = app_in_main();
        type_into(&mut app, "nice :pa");
        assert_eq!(app.thread_ui.draft.text().trim_end(), "nice :pa");
        assert!(
            app.thread_ui
                .mention
                .as_ref()
                .is_some_and(|p| !p.emoji.is_empty())
        );
        let _ = app.update(Msg::Composer(iced::widget::text_editor::Action::Edit(
            iced::widget::text_editor::Edit::Paste(std::sync::Arc::new("hey :sm".to_owned())),
        )));
        assert_eq!(app.composer.text().trim_end(), "hey :sm");
        assert!(app.mention.as_ref().is_some_and(|p| !p.emoji.is_empty()));
    }

    #[test]
    fn typing_goes_to_the_thread_draft_not_the_channel_draft() {
        let mut app = app_in_main();
        type_into(&mut app, "hello\nthere");
        assert_eq!(app.thread_ui.draft.text(), "hello\nthere");
        assert_eq!(app.composer.text().trim(), "");
        let _ = app.update(ThreadMsg::Send.into());
        assert_eq!(app.thread_ui.draft.text().trim(), "", "cleared by the send");
    }

    #[test]
    fn an_emoji_picked_for_the_thread_lands_in_its_draft() {
        let mut app = app_in_main();
        let _ = app.update(
            crate::expressions::ExprMsg::OpenPicker(crate::expressions::PickTarget::Thread).into(),
        );
        let _ = app.update(crate::expressions::ExprMsg::PickEmoji("\u{1F980}".into()).into());
        assert_eq!(app.thread_ui.draft.text().trim(), "\u{1F980}");
        assert_eq!(app.composer.text().trim(), "");
        assert!(app.emoji_picker.is_none());
    }

    #[test]
    fn completing_a_mention_replaces_the_typed_name_in_the_thread_draft() {
        let mut app = app_in_main();
        type_into(&mut app, "hi @ad");
        app.thread_ui.mention = Some(crate::app::MentionPopup {
            query: "ad".into(),
            candidates: vec![crate::richtext::Mentionable::role(
                crate::backend::RoleId::new("r1"),
                "Admins".to_owned(),
                None,
            )],
            commands: vec![],
            emoji: vec![],
            selected: 0,
        });
        let _ = app.update(ThreadMsg::MentionPick(0).into());
        assert_eq!(app.thread_ui.draft.text(), "hi @Admins ");
        assert!(app.thread_ui.mention.is_none());
    }

    // ---- paging ----

    fn many(n: i64, from: i64) -> Vec<ThreadInfo> {
        (0..n)
            .map(|i| info(&format!("t{}", from - i), from - i))
            .collect()
    }

    #[test]
    fn a_full_page_leaves_a_cursor_and_a_short_one_does_not() {
        let mut set = Threads::default();
        assert_eq!(set.next_cursor(&ch()), None);
        set.set_list(&ch(), many(PAGE_SIZE as i64, 100));
        assert_eq!(set.next_cursor(&ch()), Some(100 - PAGE_SIZE as i64 + 1));
        set.append(&ch(), many(3, 40));
        assert_eq!(set.next_cursor(&ch()), None);
        assert_eq!(set.of(&ch()).len(), PAGE_SIZE + 3);
    }

    #[test]
    fn a_page_appended_twice_adds_no_duplicates() {
        let mut set = Threads::default();
        set.set_list(&ch(), many(PAGE_SIZE as i64, 100));
        set.append(&ch(), many(PAGE_SIZE as i64, 50));
        set.append(&ch(), many(PAGE_SIZE as i64, 50));
        assert_eq!(set.of(&ch()).len(), 2 * PAGE_SIZE);
        // The next page starts below the oldest thread of the last one.
        assert_eq!(set.next_cursor(&ch()), Some(1));
    }

    #[test]
    fn a_newer_event_does_not_move_the_cursor() {
        let mut set = Threads::default();
        set.set_list(&ch(), many(PAGE_SIZE as i64, 100));
        let c = set.next_cursor(&ch());
        set.upsert_event(info("new", 500));
        set.upsert_event(info("old", 3));
        assert_eq!(set.next_cursor(&ch()), c);
    }
}
