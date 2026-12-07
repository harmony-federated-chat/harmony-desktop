// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The composer: typing, mentions, sending, and the actions on a message.

use std::sync::Arc;

use iced::Task;
use iced::widget::{operation, scrollable, text_editor};

use crate::backend::now_ms;
use crate::richtext::{self};
use crate::state::Nav;

use super::*;

impl App {
    /// Recomputes the mention suggestions from the text before the cursor.
    pub(super) fn refresh_mention(&mut self) {
        let popup = (|| {
            let chat = self.chat.as_ref()?;
            let pos = self.composer.cursor().position;
            let line = self.composer.line(pos.line)?;
            let before = line.text.get(..pos.column.min(line.text.len()))?;
            if pos.line == 0
                && let Some(query) = crate::integrations::command_query(before)
            {
                let commands = chat.command_candidates(query);
                if !commands.is_empty() {
                    return Some(MentionPopup {
                        query: query.to_owned(),
                        candidates: Vec::new(),
                        commands,
                        selected: 0,
                    });
                }
            }
            let (_, query) = richtext::mention_query(before)?;
            let candidates = chat.mention_candidates(query);
            (!candidates.is_empty()).then(|| MentionPopup {
                query: query.to_owned(),
                candidates,
                commands: Vec::new(),
                selected: 0,
            })
        })();
        self.mention = popup;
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

    pub(super) fn submit(&mut self) -> Task<Msg> {
        let text = self.composer.text();
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        if let Some(id) = self.editing.take() {
            let content = chat.resolve_mentions(text.trim()).text;
            let Some(ch) = chat.current_channel().cloned() else {
                return Task::none();
            };
            self.composer = text_editor::Content::new();
            if content.is_empty() {
                return Task::none();
            }
            chat.edit_local(&ch, &id, content.clone());
            return self.call(
                move |b| Box::pin(async move { b.edit_message(ch, id, content).await }),
                Msg::Ignored,
            );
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
                    Msg::DmOpened,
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
            Msg::MentionPick(i) => {
                let Some(pop) = self.mention.take() else {
                    return Task::none();
                };
                // Select the typed "@query" (or "/query") and replace it with the full name.
                let picked = if pop.commands.is_empty() {
                    pop.candidates.get(i).map(|c| format!("@{} ", c.name))
                } else {
                    pop.commands.get(i).map(|c| format!("/{} ", c.name))
                };
                let Some(picked) = picked else {
                    return Task::none();
                };
                for _ in 0..=pop.query.chars().count() {
                    self.composer
                        .perform(text_editor::Action::Select(text_editor::Motion::Left));
                }
                self.composer
                    .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                        Arc::new(picked),
                    )));
                return operation::focus("composer");
            }
            Msg::Composer(action) => {
                let is_edit = action.is_edit();
                self.composer.perform(action);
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
                    let fx = chat.send_result(&channel, &client_id, result);
                    return self.run_effects(fx);
                }
            }
            Msg::Retry(id) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.current_channel().cloned() else {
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
                let Some(chat) = &self.chat else {
                    return Task::none();
                };
                if let Some(m) = chat.threads.message(&id) {
                    // A message of the open thread is edited in the panel.
                    let text = chat.mention_text(&m.content);
                    self.thread_ui.edit = Some((id, text));
                    return Task::none();
                }
                let Some(ch) = chat.current_channel() else {
                    return Task::none();
                };
                if let Some(m) = chat.timeline(ch).and_then(|t| t.get(&id)) {
                    self.composer = text_editor::Content::with_text(&chat.mention_text(&m.content));
                    self.composer
                        .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                    self.editing = Some(id);
                    self.reply_to = None;
                    return operation::focus("composer");
                }
            }
            Msg::Delete(id) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.channel_of_message(&id) else {
                    return Task::none();
                };
                chat.delete_local(&ch, &id);
                return self.call(
                    move |b| Box::pin(async move { b.delete_message(ch, id).await }),
                    Msg::Ignored,
                );
            }
            Msg::React(id, emoji) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.channel_of_message(&id) else {
                    return Task::none();
                };
                if let Some(added) = chat.toggle_reaction(&ch, &id, &emoji) {
                    if added {
                        self.note_emoji(&emoji);
                    }
                    return self.call(
                        move |b| {
                            Box::pin(async move { b.set_reaction(ch, id, emoji, added).await })
                        },
                        Msg::Ignored,
                    );
                }
            }
            Msg::CancelCompose => {
                self.reply_to = None;
                self.thread_ui.edit = None;
                if self.editing.take().is_some() {
                    self.composer = text_editor::Content::new();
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
}
