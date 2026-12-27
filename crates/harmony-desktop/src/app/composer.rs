// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The composer: typing, mentions, sending, and the actions on a message.

use iced::Task;
use iced::widget::{operation, scrollable, text_editor};

use crate::backend::now_ms;
use crate::state::{Nav, Toggled};

use super::*;
use crate::expressions::{Resume, SendFrom};

fn is_opened<T>(result: &Res<T>) -> bool {
    matches!(result, Err(e) if e.0 == crate::backend::CHANNEL_OPENED)
}

impl App {
    /// Recomputes the mention suggestions from the text before the cursor.
    pub(crate) fn refresh_mention(&mut self) {
        self.mention = self
            .chat
            .as_ref()
            .and_then(|chat| crate::compose_keys::mention_popup(chat, &self.composer));
    }

    /// Says that an emoji of another community went as its name only.
    pub(crate) fn note_dropped(&mut self, dropped: &[String]) {
        if !dropped.is_empty() {
            self.toast_as(
                crate::theme::ToastKind::Warning,
                crate::expressions::SENT_AS_TEXT,
            );
        }
    }

    pub(super) fn dispatch_send(&self, out: crate::backend::OutgoingMessage) -> Task<Msg> {
        let (channel, client_id) = (out.channel.clone(), out.client_id.clone());
        self.call(
            move |b| Box::pin(async move { b.send_message(out).await }),
            move |result| Msg::SendDone {
                channel: channel.clone(),
                client_id: client_id.clone(),
                result,
            },
        )
    }

    /// Shows the edited message at once, and sends the edit.
    pub(crate) fn dispatch_edit(
        &mut self,
        channel: ChannelId,
        id: MessageId,
        content: String,
    ) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        let known = chat
            .threads
            .message(&id)
            .or_else(|| chat.timeline(&channel)?.get(&id));
        let before = known.map(|m| m.content.clone());
        chat.edit_local(&channel, &id, content.clone());
        let (ch, mid, text) = (channel.clone(), id.clone(), content.clone());
        self.call(
            move |b| Box::pin(async move { b.edit_message(ch, mid, text).await }),
            move |result| Msg::EditDone {
                channel: channel.clone(),
                id: id.clone(),
                before: before.clone(),
                content: content.clone(),
                result,
            },
        )
    }

    /// The channel is open to more people than the message was written for. It was not sent: its
    /// text goes back into the box, if that is empty, or the message stays to be tried again.
    fn give_back(&mut self, channel: &ChannelId, client_id: &MessageId) {
        self.toast(crate::backend::CHANNEL_OPENED.to_owned());
        let Some(chat) = &mut self.chat else {
            return;
        };
        if chat.current_channel() != Some(channel)
            || self.editing.is_some()
            || !self.composer.text().trim().is_empty()
        {
            return;
        }
        if let Some(m) = chat.take_back(channel, client_id) {
            let nav = chat.nav_of(&m.channel);
            chat.keep_picks(&nav, Field::Draft, &m.content);
            self.composer = text_editor::Content::with_text(&chat.edit_text_in(&nav, &m.content));
            self.composer
                .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
            self.reply_to = m.reply_to.map(|r| r.id);
        }
    }

    pub(super) fn submit(&mut self) -> Task<Msg> {
        let text = self.composer.text();
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        // An emoji of another community typed by name: what can be used is asked first.
        if let Some(ch) = chat.current_channel().cloned()
            && !(chat.dm(&ch)).is_some_and(|d| d.status != crate::backend::DmStatus::Open)
            && chat.needs_usable(&ch, &text)
        {
            let resume = Resume {
                from: SendFrom::Composer,
                text,
            };
            return self.ask_usable(ch, Some(resume));
        }
        if let Some(id) = self.editing.take() {
            let Some(ch) = chat.current_channel().cloned() else {
                return Task::none();
            };
            let content = chat.resolve_edit(&ch, Field::Draft, text.trim()).text;
            self.composer = text_editor::Content::new();
            if content.is_empty() {
                return Task::none();
            }
            return self.dispatch_edit(ch, id, content);
        }
        if self.uploading > 0 {
            return Task::none();
        }
        // A DM with someone new is a draft: its first message starts it as a request.
        if let Nav::Dm(id) = &chat.nav
            && let Some(dm) = chat.dm(id)
        {
            if dm.status.locked() {
                return Task::none();
            }
            if dm.status == crate::backend::DmStatus::Draft {
                let content = chat.resolve_mentions(text.trim()).text;
                if !self.attachments.is_empty() {
                    self.toast_as(
                        crate::theme::ToastKind::Warning,
                        "No attachments until they accept your message.",
                    );
                    return Task::none();
                }
                let Some(to) = dm.participants.first().map(|u| u.id.clone()) else {
                    return Task::none();
                };
                let persona = dm.my_persona.clone();
                if content.is_empty() {
                    return Task::none();
                }
                self.composer = text_editor::Content::new();
                self.mention = None;
                return self.call(
                    move |b| {
                        Box::pin(async move { b.send_first_message(to, content, persona).await })
                    },
                    Msg::FirstMessageSent,
                );
            }
        }
        if let Some(ch) = chat.current_channel() {
            let wait = chat.slow_remaining(ch, now_ms());
            if wait > 0 {
                self.toast_as(
                    crate::theme::ToastKind::Warning,
                    format!("Slow mode: you can send again in {wait} s."),
                );
                return Task::none();
            }
        }
        let attachments = std::mem::take(&mut self.attachments);
        let Some(out) = chat.send(&text, self.reply_to.take(), attachments.clone(), now_ms())
        else {
            self.attachments = attachments;
            return Task::none();
        };
        self.composer = text_editor::Content::new();
        self.mention = None;
        self.held = None;
        Task::batch([
            self.dispatch_send(out),
            operation::snap_to(TIMELINE, scrollable::RelativeOffset::START),
        ])
    }

    /// Remembers that the user used `emoji`, for their quick reactions and the picker.
    pub(crate) fn note_emoji(&mut self, emoji: &str) {
        self.emoji_usage.record(emoji, crate::backend::now_ms());
        crate::prefs::save_emoji_usage(&self.emoji_usage);
    }

    // The arms are as they were before the split; with the `_ => {}` fallthrough clippy would
    // like the inner `if` as a guard.
    #[allow(clippy::collapsible_match)]
    pub(super) fn update_composer(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::MentionStep(d) => {
                if let Some(pop) = &mut self.mention {
                    crate::compose_keys::step_selection(pop, d);
                }
            }
            Msg::MentionPick(i) => {
                let Some(pop) = self.mention.take() else {
                    return Task::none();
                };
                if let Some(chat) = &mut self.chat {
                    let (before, after) =
                        crate::compose_keys::around_completion(&self.composer, &pop);
                    chat.note_pick(&chat.nav.clone(), Field::Draft, (&before, &after), &pop, i);
                }
                if !crate::compose_keys::complete_mention(&mut self.composer, &pop, i) {
                    return Task::none();
                }
                return operation::focus("composer");
            }
            Msg::Composer(action) => {
                let is_edit = action.is_edit();
                // A click focuses this box and unfocuses the others (thread, lanes): two focused
                // boxes would both take Enter, the first one in the window winning.
                let clicked = matches!(action, iced::widget::text_editor::Action::Click(_));
                self.composer.perform(action);
                if clicked {
                    self.refresh_mention();
                    return operation::focus("composer");
                }
                self.refresh_mention();
                if is_edit {
                    let now = now_ms();
                    if let Some(chat) = &mut self.chat {
                        if let Some(ch) = chat.current_channel().cloned() {
                            if chat.should_send_typing(now)
                                && !self.composer.text().trim().is_empty()
                            {
                                return self.call(
                                    move |b| Box::pin(async move { b.send_typing(ch).await }),
                                    Msg::TypingSent,
                                );
                            }
                        }
                    }
                }
            }
            Msg::Submit => return self.submit(),
            Msg::SendDone {
                channel,
                client_id,
                result,
            } => {
                if let Some(chat) = &mut self.chat {
                    match &result {
                        Ok(_) => chat.note_sent(&channel, now_ms()),
                        Err(e) => chat.note_refused(&channel, &e.0, now_ms()),
                    }
                    // An earlier try may have stored it, with the answer lost.
                    if is_opened(&result) {
                        let (ch, id) = (channel.clone(), client_id.clone());
                        return self.call(
                            move |b| Box::pin(async move { b.find_sent(ch, id).await }),
                            move |found| Msg::OpenedSend {
                                channel: channel.clone(),
                                client_id: client_id.clone(),
                                found,
                            },
                        );
                    }
                    let dropped = result.as_ref().ok().map(|m| m.dropped_pictures.clone());
                    let fx = chat.send_result(&channel, &client_id, result);
                    self.note_dropped(&dropped.unwrap_or_default());
                    return self.run_effects(fx);
                }
            }
            Msg::OpenedSend {
                channel,
                client_id,
                found,
            } => {
                if let Some(chat) = &mut self.chat {
                    let result = match found {
                        Ok(Some(sent)) => Ok(sent),
                        _ => Err(crate::backend::BackendError(
                            crate::backend::CHANNEL_OPENED.into(),
                        )),
                    };
                    let lost = result.is_err();
                    let fx = chat.send_result(&channel, &client_id, result);
                    if lost {
                        self.give_back(&channel, &client_id);
                    }
                    return self.run_effects(fx);
                }
            }
            Msg::EditDone {
                channel,
                id,
                before,
                content,
                result,
            } => {
                let opened = is_opened(&result);
                match result {
                    Ok(dropped) => self.note_dropped(&dropped),
                    Err(e) => self.toast(e.0),
                }
                if let (true, Some(chat), Some(before)) = (opened, &mut self.chat, before) {
                    // The others still see the old text.
                    chat.edit_local(&channel, &id, before);
                    let nav = chat.nav_of(&channel);
                    let text = chat.edit_text_in(&nav, &content);
                    if chat.threads.message(&id).is_some() {
                        if self.thread_ui.edit.is_none() {
                            chat.keep_picks(&nav, Field::ThreadEdit, &content);
                            self.thread_ui.edit = Some((id, text));
                        }
                    } else if chat.current_channel() == Some(&channel)
                        && self.editing.is_none()
                        && self.composer.text().trim().is_empty()
                    {
                        chat.keep_picks(&nav, Field::Draft, &content);
                        self.composer = text_editor::Content::with_text(&text);
                        self.editing = Some(id);
                    }
                }
            }
            Msg::Retry(id) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.channel_of_message(&id) else {
                    return Task::none();
                };
                if let Some(out) = chat.retry(&ch, &id) {
                    return self.dispatch_send(out);
                }
            }
            Msg::Format(fmt) => crate::compose_keys::apply(&mut self.composer, fmt),
            Msg::Reply(id) => {
                self.reply_to = Some(id);
                self.editing = None;
                return operation::focus("composer");
            }
            Msg::Edit(id) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                if let Some(m) = chat.threads.message(&id) {
                    // A message of the open thread is edited in the panel.
                    let (nav, content) = (chat.nav_of(&m.channel), m.content.clone());
                    let text = chat.edit_text_in(&nav, &content);
                    chat.keep_picks(&nav, Field::ThreadEdit, &content);
                    self.thread_ui.edit = Some((id, text));
                    return Task::none();
                }
                let Some(ch) = chat.current_channel() else {
                    return Task::none();
                };
                if let Some(m) = chat.timeline(ch).and_then(|t| t.get(&id)) {
                    let (nav, content) = (chat.nav_of(&m.channel), m.content.clone());
                    self.composer =
                        text_editor::Content::with_text(&chat.edit_text_in(&nav, &content));
                    chat.keep_picks(&nav, Field::Draft, &content);
                    self.composer
                        .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                    self.editing = Some(id);
                    self.reply_to = None;
                    return operation::focus("composer");
                }
            }
            Msg::EditLast => {
                if self.editing.is_some()
                    || !crate::compose_keys::is_empty(&self.composer)
                    || !self.attachments.is_empty()
                    || self.uploading > 0
                {
                    return Task::none();
                }
                let id = self.chat.as_ref().and_then(|chat| {
                    let t = chat.timeline(chat.current_channel()?)?;
                    let messages = (!t.has_newer).then_some(&t.messages)?;
                    let m = crate::compose_keys::last_own_to_edit(messages, &chat.me.id)?;
                    Some(m.id.clone())
                });
                if let Some(id) = id {
                    return self.update_composer(Msg::Edit(id));
                }
            }
            Msg::Delete(id) => {
                if self.shift {
                    return self.delete_message(id);
                }
                self.dialog = Some(Dialog::Confirm(
                    crate::app::Confirm::DeleteMessage(id),
                    crate::app::Form::default(),
                ));
            }
            Msg::React(id, emoji) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.channel_of_message(&id) else {
                    return Task::none();
                };
                if let Some(done) = chat.toggle_reaction(&ch, &id, &emoji) {
                    if done.added {
                        self.note_emoji(&done.emoji);
                    }
                    let (channel, message, press) = (ch.clone(), id.clone(), done.clone());
                    return self.call(
                        move |b| {
                            let Toggled {
                                emoji, tag, added, ..
                            } = press;
                            Box::pin(async move { b.set_reaction(ch, id, emoji, tag, added).await })
                        },
                        move |r| {
                            Msg::ReactionDone(channel.clone(), message.clone(), done.clone(), r)
                        },
                    );
                }
            }
            Msg::CancelCompose => {
                // Esc closes open suggestions first, as in a lane.
                if self.mention.take().is_some() {
                    return Task::none();
                }
                self.reply_to = None;
                let in_thread = self.thread_ui.edit.take().is_some();
                if self.editing.take().is_some() {
                    self.composer = text_editor::Content::new();
                } else if in_thread {
                    // Back to the field the thread is written in.
                    return operation::focus("thread-composer");
                }
            }

            Msg::TypingSent(r) => {
                if let Err(e) = r {
                    eprintln!("typing notice not sent: {}", e.0);
                }
            }
            _ => {}
        }
        Task::none()
    }
}

impl App {
    /// Deletes a message now (asked first, or Shift was held).
    pub(crate) fn delete_message(&mut self, id: MessageId) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        let Some(ch) = chat.channel_of_message(&id) else {
            return Task::none();
        };
        chat.delete_local(&ch, &id);
        self.call(
            move |b| Box::pin(async move { b.delete_message(ch, id).await }),
            Msg::Ignored,
        )
    }
}

#[cfg(test)]
mod markdown_tests {
    use super::*;
    use crate::compose_keys::Fmt;
    use crate::mock::MockBackend;

    fn app() -> App {
        App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        )
        .0
    }

    /// Opens a draft DM with someone who has no 1:1 DM yet (the mock's farid).
    fn draft_app() -> App {
        let mut app = app();
        let backend = Arc::clone(&app.backend);
        let me = crate::backend::User {
            id: UserId::new("u-me"),
            name: "Me".into(),
            handle: "me@harmony.example".into(),
            presence: crate::backend::Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        };
        app.chat = Some(Chat::new(me));
        app.screen = Screen::Main;
        let dm = futures_lite_block(backend.open_dm(vec![UserId::new("u-farid")])).unwrap();
        let _ = app.update(Msg::DmOpened(Ok(dm)));
        app
    }

    fn futures_lite_block<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn opening_a_dm_with_someone_new_shows_an_empty_draft() {
        let app = draft_app();
        let chat = app.chat.as_ref().unwrap();
        let Nav::Dm(id) = &chat.nav else {
            panic!("not in a DM")
        };
        assert_eq!(chat.dm(id).unwrap().status, crate::backend::DmStatus::Draft);
    }

    #[test]
    fn a_first_message_with_an_attachment_is_refused_with_a_note() {
        let mut app = draft_app();
        app.composer = text_editor::Content::with_text("hello");
        app.attachments = vec![Attachment {
            id: String::new(),
            name: "a.png".into(),
            size: 1,
            mime: "image/png".into(),
        }];
        let _ = app.submit();
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|(t, ..)| t.contains("until"))
        );
        assert_eq!(app.composer.text().trim_end(), "hello", "the text is kept");
    }

    #[test]
    fn the_first_message_opens_a_waiting_conversation_that_takes_no_more() {
        let mut app = draft_app();
        app.composer = text_editor::Content::with_text("hello farid");
        let _ = app.submit();
        assert!(app.composer.text().trim().is_empty());
        let backend = Arc::clone(&app.backend);
        let dm = futures_lite_block(backend.send_first_message(
            UserId::new("u-farid"),
            "hello farid".into(),
            None,
        ))
        .unwrap();
        assert_eq!(dm.status, crate::backend::DmStatus::Waiting);
        let _ = app.update(Msg::DmOpened(Ok(dm)));
        let chat = app.chat.as_ref().unwrap();
        assert!(
            chat.dms
                .iter()
                .all(|d| d.status != crate::backend::DmStatus::Draft),
            "the draft is replaced"
        );
        let Nav::Dm(id) = &chat.nav else { panic!() };
        assert_eq!(
            chat.dm(id).unwrap().status,
            crate::backend::DmStatus::Waiting
        );
        // The waiting DM takes no more messages.
        assert!(chat.dm(id).unwrap().status.locked());
    }

    #[test]
    fn a_failed_typing_notice_shows_no_error() {
        let mut app = app();
        let _ = app.update(Msg::TypingSent(Err(crate::backend::BackendError(
            "rate limited".into(),
        ))));
        assert!(app.toast.is_none());
    }

    #[test]
    fn clicking_a_spoiler_reveals_only_that_one() {
        let mut app = app();
        let _ = app.update(Msg::RevealSpoiler(MessageId::new("m1"), 1));
        assert!(app.revealed.contains(&(MessageId::new("m1"), 1)));
        assert!(!app.revealed.contains(&(MessageId::new("m1"), 0)));
        assert!(!app.revealed.contains(&(MessageId::new("m2"), 1)));
    }

    #[test]
    fn a_shortcut_wraps_the_selected_text() {
        let mut app = app();
        app.composer = text_editor::Content::with_text("say hello");
        app.composer
            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        for _ in 0..5 {
            app.composer
                .perform(text_editor::Action::Select(text_editor::Motion::Left));
        }
        let _ = app.update(Msg::Format(Fmt::Italic));
        assert_eq!(app.composer.text().trim_end(), "say *hello*");
    }

    #[test]
    fn links_to_other_schemes_are_never_opened() {
        // The parser makes no link of them, and the handler double-checks.
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "/relative",
            "mailto:a@b.c",
        ] {
            assert!(!harmony_markdown::is_valid_target(bad), "{bad}");
            let mut app = app();
            let _ = app.update(Msg::OpenLink(bad.to_owned()));
            assert!(app.toast.is_none(), "{bad}");
        }
    }

    use crate::backend::{Channel, ChannelId, ChannelKind, MessageId};
    use iced::widget::text_editor::{Action, Edit, Motion};

    /// An app in a community with two text channels and a voice channel all called "general".
    fn twins() -> (App, ChannelId) {
        let (mut app, g) = crate::wayout::app_tests::app();
        let chat = app.chat.as_mut().expect("signed in");
        let _ = chat.select_community(&g);
        let mut d = chat.detail(&g).expect("loaded").clone();
        let template = d.categories[0].channels[0].clone();
        let channel = |id: &str, name: &str, kind| Channel {
            id: ChannelId::new(id),
            name: name.into(),
            kind,
            ..template.clone()
        };
        d.categories.truncate(1);
        d.categories[0].channels = vec![
            channel("here", "here", ChannelKind::Text),
            channel("one", "general", ChannelKind::Text),
            channel("two", "general", ChannelKind::Text),
        ];
        d.voice = vec![channel("talk", "General", ChannelKind::Voice)];
        chat.set_detail(d);
        let here = ChannelId::new("here");
        let _ = app.update(Msg::SelectChannel(g, here.clone()));
        (app, here)
    }

    fn act(app: &mut App, action: Action) {
        let _ = app.update(Msg::Composer(action));
    }

    fn typed(app: &mut App, s: &str) {
        act(app, Action::Edit(Edit::Paste(Arc::new(s.to_owned()))));
    }

    /// Types `#gen` and picks the channel `id` from the suggestions.
    fn pick(app: &mut App, id: &str) {
        typed(app, "#gen");
        let pop = app.mention.as_ref().expect("suggestions");
        let id = crate::richtext::MentionKind::Channel(ChannelId::new(id));
        let i = pop
            .candidates
            .iter()
            .position(|c| c.kind == id)
            .expect("offered");
        let _ = app.update(Msg::MentionPick(i));
    }

    fn erase_all(app: &mut App) {
        act(app, Action::SelectAll);
        act(app, Action::Edit(Edit::Backspace));
    }

    /// Sends what is in the composer and returns the content of the new message.
    fn sent(app: &mut App, here: &ChannelId) -> String {
        let _ = app.update(Msg::Submit);
        let chat = app.chat.as_ref().unwrap();
        let t = chat.timeline(here).expect("timeline");
        t.messages
            .last()
            .expect("a message")
            .content
            .trim()
            .to_owned()
    }

    /// A message of mine in `here`, with `content`.
    fn mine(app: &mut App, here: &ChannelId, content: &str) -> MessageId {
        typed(app, "x");
        let _ = app.update(Msg::Submit);
        let chat = app.chat.as_mut().unwrap();
        let id = chat
            .timeline(here)
            .unwrap()
            .messages
            .last()
            .unwrap()
            .id
            .clone();
        chat.edit_local(here, &id, content.to_owned());
        id
    }

    /// What saving the open edit stores.
    fn saved(app: &mut App, here: &ChannelId, id: &MessageId) -> String {
        let _ = app.update(Msg::Submit);
        let chat = app.chat.as_ref().unwrap();
        let m = chat
            .timeline(here)
            .and_then(|t| t.get(id))
            .expect("still there");
        m.content.trim().to_owned()
    }

    #[test]
    fn an_erased_pick_does_not_decide_the_next_one() {
        let (mut app, here) = twins();
        pick(&mut app, "talk");
        erase_all(&mut app);
        pick(&mut app, "two");
        assert_eq!(sent(&mut app, &here), "<#two>");
    }

    #[test]
    fn a_pick_erased_next_to_other_text_does_not_decide_either() {
        let (mut app, here) = twins();
        typed(&mut app, "see ");
        pick(&mut app, "talk");
        for _ in 0.."#General ".len() {
            act(&mut app, Action::Edit(Edit::Backspace));
        }
        pick(&mut app, "two");
        assert_eq!(sent(&mut app, &here), "see <#two>");
    }

    #[test]
    fn an_emptied_field_forgets_its_picks() {
        let (mut app, here) = twins();
        pick(&mut app, "talk");
        erase_all(&mut app);
        typed(&mut app, "#general");
        assert_eq!(sent(&mut app, &here), "<#one>");
    }

    #[test]
    fn leaving_the_channel_forgets_the_picks() {
        let (mut app, here) = twins();
        pick(&mut app, "talk");
        let g = app.chat.as_ref().unwrap().communities[0].id.clone();
        let _ = app.update(Msg::SelectChannel(g.clone(), ChannelId::new("one")));
        let _ = app.update(Msg::SelectChannel(g, here.clone()));
        typed(&mut app, "#general");
        assert_eq!(sent(&mut app, &here), "<#one>");
    }

    #[test]
    fn a_pick_in_front_leaves_the_later_links_where_they_led() {
        let (mut app, here) = twins();
        typed(&mut app, "#general ");
        pick(&mut app, "two");
        act(&mut app, Action::Move(Motion::DocumentStart));
        pick(&mut app, "talk");
        assert_eq!(sent(&mut app, &here), "<#talk> <#one> <#two>");
    }

    #[test]
    fn a_link_typed_or_picked_in_front_while_editing_keeps_the_others() {
        let (mut app, here) = twins();
        let id = mine(&mut app, &here, "<#two> <#talk>");
        let _ = app.update(Msg::Edit(id.clone()));
        act(&mut app, Action::Move(Motion::DocumentStart));
        for c in "#general ".chars() {
            typed(&mut app, &c.to_string());
        }
        act(&mut app, Action::Move(Motion::DocumentStart));
        pick(&mut app, "talk");
        assert_eq!(saved(&mut app, &here, &id), "<#talk> <#one> <#two> <#talk>");
    }

    #[test]
    fn deleting_the_first_of_two_links_leaves_the_second_where_it_led() {
        let (mut app, here) = twins();
        pick(&mut app, "two");
        pick(&mut app, "talk");
        act(&mut app, Action::Move(Motion::DocumentStart));
        for _ in 0.."#general ".len() {
            act(&mut app, Action::Edit(Edit::Delete));
        }
        assert_eq!(sent(&mut app, &here), "<#talk>");
    }

    #[test]
    fn a_pick_made_while_editing_counts() {
        let (mut app, here) = twins();
        let id = mine(&mut app, &here, "old");
        let _ = app.update(Msg::Edit(id.clone()));
        erase_all(&mut app);
        pick(&mut app, "two");
        assert_eq!(saved(&mut app, &here, &id), "<#two>");
    }

    #[test]
    fn an_edit_keeps_the_links_and_loses_the_deleted_one() {
        let (mut app, here) = twins();
        let id = mine(&mut app, &here, "<#two> and <#talk>");
        let _ = app.update(Msg::Edit(id.clone()));
        act(&mut app, Action::Move(Motion::DocumentStart));
        for _ in 0.."#general and ".len() {
            act(&mut app, Action::Edit(Edit::Delete));
        }
        assert_eq!(saved(&mut app, &here, &id), "<#talk>");
    }

    #[test]
    fn a_cancelled_edit_leaves_no_picks_behind() {
        let (mut app, here) = twins();
        let id = mine(&mut app, &here, "<#talk>");
        let _ = app.update(Msg::Edit(id));
        let _ = app.update(Msg::CancelCompose);
        typed(&mut app, "#general");
        assert_eq!(sent(&mut app, &here), "<#one>");
    }
}
