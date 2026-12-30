// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The timeline: message pages, live events, hovering, reactions and read receipts.

use iced::Task;

use crate::backend::{AroundPage, Event, MessageId, MessagePage, now_ms};
use crate::files::{self};
use crate::state::Nav;

use super::*;
use crate::refresh::Part;

/// The messages of a jump to a message.
#[derive(Debug, Clone)]
pub enum JumpMsg {
    /// Go to this message of the open channel.
    To(MessageId),
    /// Go to this message of a chat on screen: the main one or one beside it.
    In(ChannelId, MessageId),
    /// The page around the message arrived.
    Around {
        channel: ChannelId,
        id: MessageId,
        result: Res<AroundPage>,
    },
    /// Back to the latest messages of a chat.
    Present(ChannelId),
    PresentLoaded(ChannelId, Res<MessagePage>),
    /// The test hook `HARMONY_MOCK_OPEN=jump`: go to the message in the middle of the page.
    Demo,
}

/// Messages loaded around a jump target.
const AROUND_SIZE: usize = 50;

impl App {
    /// The list on screen that shows `channel`: the main chat's, or that of a chat beside it.
    fn list_of(&self, channel: &ChannelId) -> Option<iced::widget::Id> {
        if self.chat.as_ref()?.current_channel() == Some(channel) {
            return Some(TIMELINE.into());
        }
        let beside = self
            .extras
            .list
            .iter()
            .find(|x| x.channel() == Some(channel))?;
        Some(crate::extras::timeline_id(beside.id))
    }

    /// Scrolls the chat that shows `channel` to a message that was highlighted there, and
    /// holds it there.
    fn show_message(&mut self, channel: &ChannelId, id: &MessageId) -> Task<Msg> {
        self.held = Some((channel.clone(), id.clone()));
        self.keep_place(true)
    }

    /// Scrolls to the held message again, if `moved` says the chat may have moved it. A chat
    /// that left the screen holds nothing.
    pub(crate) fn keep_place(&mut self, moved: bool) -> Task<Msg> {
        let Some((channel, id)) = &self.held else {
            return Task::none();
        };
        let Some(list) = self.list_of(channel) else {
            self.held = None;
            return Task::none();
        };
        if moved {
            crate::search::go_to(list, id)
        } else {
            Task::none()
        }
    }

    pub(crate) fn message_gone(&mut self) {
        self.toast_as(
            crate::theme::ToastKind::Info,
            "That message is no longer available.",
        );
    }

    pub(super) fn update_jump(&mut self, msg: JumpMsg) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        let Some(main) = chat.current_channel().cloned() else {
            return Task::none();
        };
        match msg {
            JumpMsg::Demo => {
                let Some(tl) = chat.timeline(&main) else {
                    return Task::none();
                };
                let Some(m) = tl.messages.get(tl.messages.len() / 2) else {
                    return Task::none();
                };
                let id = m.id.clone();
                return self.update_jump(JumpMsg::To(id));
            }
            JumpMsg::To(id) => return self.update_jump(JumpMsg::In(main, id)),
            JumpMsg::In(channel, id) => match chat.jump_to(&channel, &id, self.now) {
                crate::state::Jump::Show => return self.show_message(&channel, &id),
                crate::state::Jump::Load => {
                    return self.call(
                        {
                            let (ch, id) = (channel.clone(), id.clone());
                            move |b| {
                                Box::pin(
                                    async move { b.messages_around(ch, id, AROUND_SIZE).await },
                                )
                            }
                        },
                        move |result| {
                            Msg::Locate(JumpMsg::Around {
                                channel: channel.clone(),
                                id: id.clone(),
                                result,
                            })
                        },
                    );
                }
            },
            JumpMsg::Around {
                channel,
                id,
                result,
            } => {
                let now = self.now;
                match result.map(|p| chat.on_around(&channel, &id, p, now)) {
                    Ok(true) => {
                        return Task::batch([
                            self.show_message(&channel, &id),
                            self.fetch_previews(),
                        ]);
                    }
                    Ok(false) | Err(_) => self.message_gone(),
                }
            }
            JumpMsg::Present(channel) => {
                self.held = None;
                return self.call(
                    {
                        let ch = channel.clone();
                        move |b| Box::pin(async move { b.load_messages(ch, None, PAGE_SIZE).await })
                    },
                    move |r| Msg::Locate(JumpMsg::PresentLoaded(channel.clone(), r)),
                );
            }
            JumpMsg::PresentLoaded(ch, result) => match result {
                Ok(page) => {
                    let fx = chat.apply_latest(&ch, page);
                    // Its end, which is where the list starts.
                    let end = self.list_of(&ch).map_or_else(Task::none, |list| {
                        iced::widget::operation::snap_to(
                            list,
                            scrollable::RelativeOffset { x: 0.0, y: 0.0 },
                        )
                    });
                    return Task::batch([self.run_effects(fx), self.fetch_previews(), end]);
                }
                Err(e) => self.toast(format!("Could not load messages: {e}")),
            },
        }
        Task::none()
    }

    pub(super) fn update_timeline(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::Page {
                channel,
                older,
                result,
            } => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                match result {
                    Ok(page) => {
                        self.retries.ok(&Part::Page(channel.clone()));
                        let fx = chat.on_page(&channel, page, older);
                        return Task::batch([self.run_effects(fx), self.fetch_previews()]);
                    }
                    Err(e) => {
                        chat.older_failed(&channel);
                        let what = format!("Could not load messages: {e}");
                        if older {
                            self.toast(what);
                        } else {
                            // Told once, and tried again: its server may be away.
                            self.load_failed(Part::Page(channel), Some(what));
                        }
                    }
                }
            }
            Msg::ReceiptsLoaded(channel, Ok(list)) => {
                if let Some(chat) = &mut self.chat {
                    chat.set_receipts(&channel, list);
                }
            }
            Msg::PeopleChangesLoaded(channel, Ok(changes)) => {
                if let Some(chat) = &mut self.chat {
                    chat.people_changes.insert(channel, changes);
                }
            }
            Msg::PeopleChangesLoaded(_, Err(e)) => eprintln!("changes not loaded: {}", e.0),
            Msg::RequestTextsLoaded(channel, Ok(texts)) => {
                if let Some(chat) = &mut self.chat {
                    chat.request_texts.insert(channel, texts);
                }
            }
            Msg::RequestTextsLoaded(_, Err(e)) => eprintln!("request texts not loaded: {}", e.0),
            Msg::HeldLoaded(channel, Ok(line)) => {
                if let Some(chat) = &mut self.chat {
                    chat.note_held(channel, line);
                }
            }
            Msg::HeldLoaded(_, Err(e)) => eprintln!("hold not loaded: {}", e.0),
            Msg::ReceiptSettingsLoaded(Ok(settings)) => {
                if let Some(chat) = &mut self.chat {
                    chat.set_receipt_settings(settings);
                }
            }
            Msg::SetReceipts(send) => {
                if let Some(chat) = &mut self.chat {
                    chat.receipts.send = send;
                }
                return self.call(
                    move |b| Box::pin(async move { b.set_receipts(send).await }),
                    Msg::Ignored,
                );
            }
            Msg::ConvMenu => {
                let open = self.chat.as_ref().and_then(|c| match &c.nav {
                    crate::state::Nav::Dm(d) => Some(d.clone()),
                    _ => None,
                });
                self.conv_menu = open.filter(|_| self.conv_menu.is_none());
            }
            Msg::SetDmReceipts(channel, send) => {
                if let Some(chat) = &mut self.chat {
                    chat.receipts.set_choice(&channel, send);
                }
                return self.call(
                    move |b| Box::pin(async move { b.set_dm_receipts(channel, send).await }),
                    Msg::Ignored,
                );
            }
            Msg::ShowReaders(c, id) => self.dialog = Some(Dialog::Readers(c, id)),
            Msg::ReleaseHold => self.held = None,
            Msg::Scrolled(vp) => {
                if vp.absolute_offset_reversed().y < 160.0 {
                    if let Some(chat) = &mut self.chat {
                        if let Some(ch) = chat.current_channel().cloned() {
                            let fx = chat.request_older(&ch);
                            return self.run_effects(fx);
                        }
                    }
                }
            }
            Msg::Event(Event::VoiceChanged) => {
                return self.voice_refresh();
            }
            Msg::Event(ev) if crate::approval::is_approval_event(&ev) => {
                return self.approval_event(ev);
            }
            // Late words of the account that left have no place on the sign-in screen.
            Msg::Event(Event::Notice(_)) if matches!(self.screen, Screen::Login(_)) => {}
            Msg::Event(Event::Notice(text)) => {
                self.toast_as(crate::theme::ToastKind::Warning, text);
            }
            Msg::Event(Event::Refused { channels, text }) => {
                let named = self.chat.as_ref().and_then(|c| c.chat_names(&channels));
                let text = named.map_or_else(|| text.clone(), |n| format!("{n}: {text}"));
                self.toast_as(crate::theme::ToastKind::Warning, text);
                return self.load_shown_holds();
            }
            Msg::Event(Event::ReportsChanged(c)) => {
                if self.moderation.as_ref().is_some_and(|m| m.community == c) {
                    return self.update(Msg::Moderation(crate::moderation::ModMsg::Tab(
                        self.moderation
                            .as_ref()
                            .map_or(crate::moderation::ModTab::Reports, |m| m.tab),
                    )));
                }
            }
            Msg::Event(Event::SessionEnded(why)) => {
                // Said twice: the first one is on screen already, and a sign-in may be under way.
                if self.chat.is_none() && matches!(self.screen, Screen::Login(_)) {
                    return Task::none();
                }
                self.devices.reset();
                self.devices.listening = true;
                let unsent = self.chat.take().map(|c| c.unsent()).unwrap_or_default();
                self.reset_session();
                let back = self.end_call_ui();
                let mut login = self.new_login(Some(why));
                login.unsent = unsent;
                self.screen = Screen::Login(login);
                return back;
            }
            Msg::Event(ev) if crate::devices::is_devices_event(&ev) => self.devices_event(ev),
            // Nothing else matters on the sign-in screen.
            Msg::Event(_) if self.chat.is_none() => {}
            Msg::Event(Event::OwnProfile(own)) => {
                self.own.news += 1;
                return self.apply_own(*own);
            }
            Msg::Event(ev) => {
                if let Event::MessageEcho { client_id, .. } = &ev {
                    self.thread_echo(client_id);
                }
                let now = now_ms();
                let mut extra = Task::none();
                // A connection is up: what failed is tried again right away.
                if matches!(ev, Event::Resync(_)) {
                    self.own.told = crate::backend::ProfileValues::default();
                    extra = Task::batch([
                        self.load_own(),
                        self.retry_loads(crate::backend::Millis::MAX),
                    ]);
                }
                if matches!(ev, Event::ReadersChanged | Event::Resync(_)) {
                    extra = Task::batch([extra, self.refresh_readers()]);
                }
                if matches!(ev, Event::RailChanged(_)) {
                    self.rail_fresh = true;
                }
                if matches!(ev, Event::PinnedChannelsChanged(_)) {
                    self.pins_loaded = true;
                }
                if matches!(ev, Event::Resync(None)) {
                    // Until it is loaded again, the arrangement shown may be out of date.
                    self.rail_fresh = false;
                    // Back online: pictures that failed may load now, and other devices may
                    // have rearranged the rail meanwhile.
                    self.images.retry_failed();
                    // Calls may have started and ended while the connection was away.
                    self.voice.records_asked.clear();
                    let reload = self
                        .call(
                            |b| Box::pin(async move { b.load_rail().await }),
                            Msg::RailLoaded,
                        )
                        .chain(self.call(
                            |b| Box::pin(async move { b.load_pinned_channels().await }),
                            Msg::PinnedChannelsLoaded,
                        ));
                    extra = Task::batch([extra, reload]);
                }
                if let Event::CommunityChanged(c) = &ev
                    && self.moderation.as_ref().is_some_and(|m| {
                        m.tab == crate::moderation::ModTab::Roles && &m.community == c
                    })
                {
                    // Someone changed the roles, or the member list: show them as they are now.
                    extra = Task::batch([extra, self.load_roles(c.clone())]);
                }
                if let Event::CommunityDeleted { community, name } = &ev
                    && self
                        .chat
                        .as_ref()
                        .is_some_and(|c| c.current_community() == Some(community))
                {
                    self.toast_as(
                        crate::theme::ToastKind::Info,
                        format!("{name} was deleted."),
                    );
                }
                if let Event::CommunityRemoved { community, reason } = &ev
                    && let Some(chat) = &self.chat
                    && chat.current_community() == Some(community)
                    && let Some(c) = chat.communities.iter().find(|c| &c.id == community)
                    && let Some(text) = crate::wayout::removed_text(reason, &c.name)
                {
                    self.toast_as(crate::theme::ToastKind::Warning, text);
                }
                if matches!(ev, Event::Resync(None)) {
                    extra = Task::batch([extra, self.load_blocks()]);
                }
                let removed = matches!(
                    ev,
                    Event::CommunityRemoved { .. } | Event::CommunityDeleted { .. }
                );
                self.message_notices(&ev);
                if let Some(chat) = &mut self.chat {
                    let fx = chat.on_event(ev, now);
                    if removed {
                        // The open community may be gone: show where we ended up.
                        self.leave_dialog();
                        return Task::batch([self.after_navigation(fx), extra]);
                    }
                    return Task::batch([self.run_effects(fx), self.fetch_previews(), extra]);
                }
            }
            Msg::WindowFocus(focused) => {
                self.focused = focused;
                if focused {
                    let seen = self.unseen.take();
                    return self.run_effects(seen);
                }
            }
            Msg::NotificationClicked(id) => return self.open_notified(&id),
            Msg::CaughtUp { channel, result } => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                match result {
                    Ok(page) => {
                        let fx = chat.on_caught_up(&channel, page);
                        self.retries.ok(&Part::CatchUp(channel));
                        return Task::batch([self.run_effects(fx), self.fetch_previews()]);
                    }
                    Err(e) => {
                        chat.catch_up_failed(&channel);
                        // A channel deleted during the break is not worth a word.
                        if chat.exists(&channel) {
                            let what = format!("Could not load the messages again: {e}");
                            self.load_failed(Part::CatchUp(channel), Some(what));
                        } else {
                            self.load_failed(Part::CatchUp(channel), None);
                        }
                    }
                }
            }
            Msg::ReactionHover(id, emoji) => {
                let Some(chat) = &self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.current_channel().cloned() else {
                    return Task::none();
                };
                let unresolved = chat
                    .timeline(&ch)
                    .and_then(|t| t.get(&id))
                    .or_else(|| chat.threads.message(&id))
                    .and_then(|m| m.reactions.iter().find(|r| r.key() == emoji))
                    .is_some_and(crate::backend::Reaction::unresolved);
                if unresolved && self.asking.insert((id.clone(), emoji.clone())) {
                    let (ch2, id2, emoji2) = (ch.clone(), id.clone(), emoji.clone());
                    return self.call(
                        move |b| Box::pin(async move { b.reaction_users(ch2, id2, emoji2).await }),
                        move |result| Msg::ReactorsLoaded {
                            channel: ch.clone(),
                            id: id.clone(),
                            emoji: emoji.clone(),
                            result,
                        },
                    );
                }
            }
            Msg::ReactorsLoaded {
                channel,
                id,
                emoji,
                result,
            } => {
                self.asking.remove(&(id.clone(), emoji.clone()));
                if let (Some(chat), Ok(users)) = (&mut self.chat, result) {
                    chat.set_reactors(&channel, &id, &emoji, users);
                }
            }
            Msg::Tick => {
                self.now = now_ms();
                if let Some(user) = self.demo_member_roles.clone() {
                    match &self.dialog {
                        Some(Dialog::Profile(p)) if p.view.is_some() => {
                            self.demo_member_roles = None;
                            return self.update_member_roles(crate::roles::MemberRolesMsg::Open);
                        }
                        None if self.chat.as_ref().is_some_and(|c| {
                            matches!(c.nav, Nav::Channel(..)) && c.current_channel().is_some()
                        }) =>
                        {
                            return self.update(Msg::OpenProfile(user));
                        }
                        _ => {}
                    }
                }
                if let Some(tab) = self.demo_moderation {
                    let first = self
                        .chat
                        .as_ref()
                        .and_then(|c| c.communities.first().map(|g| g.id.clone()))
                        .filter(|g| self.chat.as_ref().is_some_and(|c| c.detail(g).is_some()));
                    if let Some(g) = first {
                        self.demo_moderation = None;
                        let open = self.update_moderation(if tab.is_settings() {
                            crate::moderation::ModMsg::OpenSettings(g.clone())
                        } else {
                            crate::moderation::ModMsg::Open(g.clone())
                        });
                        let shown = self.update_moderation(crate::moderation::ModMsg::Tab(tab));
                        // `HARMONY_MOCK_OPEN=community-servers` shows a list not yet saved.
                        let shown = if tab == crate::moderation::ModTab::Servers {
                            // Two members from elsewhere, whom that list would shut out.
                            if let Some(chat) = &mut self.chat
                                && let Some(mut d) = chat.detail(&g).cloned()
                            {
                                for u in d.users.iter_mut().skip(1).take(2) {
                                    u.handle = format!("{}@chat.example.net", u.id.0);
                                }
                                chat.set_detail(d);
                            }
                            use crate::servers::CommunityServersMsg as C;
                            shown
                                .chain(Task::done(
                                    C::Choose(crate::backend::FederationMode::Allowlist).into(),
                                ))
                                .chain(Task::done(C::Type("elsewhere.example".into()).into()))
                                .chain(Task::done(C::Add.into()))
                        } else {
                            shown
                        };
                        let mut tasks = vec![open, shown];
                        // `HARMONY_MOCK_OPEN=webhooks` shows a link just made.
                        if tab == crate::moderation::ModTab::Webhooks
                            && std::env::var("HARMONY_MOCK_OPEN").as_deref() == Ok("webhooks")
                        {
                            if let Some(m) = &mut self.moderation {
                                m.hooks.name = "Release bot".into();
                            }
                            tasks.push(self.update_hooks(crate::integrations::HooksMsg::Create));
                        }
                        return Task::batch(tasks);
                    }
                }
                if let Some(chat) = &mut self.chat {
                    chat.prune_typing(self.now);
                }
                if self
                    .toast
                    .as_ref()
                    .is_some_and(|(_, at, _)| self.now - at > TOAST_MS)
                {
                    self.toast = None;
                }
                return self.retry_loads(self.now);
            }

            Msg::Hover(id) => self.hovered = id,
            Msg::RowHover(row) => self.hovered_row = Some(row),
            Msg::RowUnhover(row) => {
                if self.hovered_row.as_ref() == Some(&row) {
                    self.hovered_row = None;
                }
            }
            Msg::MessageMenu(open) => {
                self.message_menu = open.map(|(channel, message, extra)| crate::msgactions::Open {
                    channel,
                    message,
                    extra,
                    at: crate::pointer::position(),
                });
            }
            Msg::DemoMoreMenu => {
                self.message_menu = self.chat.as_ref().and_then(|chat| {
                    let c = chat.current_channel()?;
                    let messages = &chat.timeline(c)?.messages;
                    let m = messages
                        .iter()
                        .rev()
                        .filter(|m| m.author != chat.me.id)
                        .nth(2)?;
                    Some(crate::msgactions::Open {
                        channel: c.clone(),
                        message: m.id.clone(),
                        extra: None,
                        at: iced::Point::new(990.0, 318.0),
                    })
                });
            }
            Msg::MessagePick(entry) => {
                self.message_menu = None;
                return self.update(*entry);
            }
            Msg::OpenLink(url) => {
                if !harmony_markdown::is_valid_target(&url) {
                    return Task::none();
                }
                if let Err(e) = files::open_url(&url) {
                    self.toast(e);
                }
            }
            Msg::RevealSpoiler(id, i) => {
                self.revealed.insert((id, i));
            }
            Msg::Unhover(id) => unhover(&mut self.hovered, &id),
            // Receipts are a nicety: a failure shows nothing.
            _ => {}
        }
        Task::none()
    }
}

/// Clears the hovered message only if it is still `left`.
fn unhover(hovered: &mut Option<MessageId>, left: &MessageId) {
    if hovered.as_ref() == Some(left) {
        *hovered = None;
    }
}

#[cfg(test)]
mod hover_tests {
    use super::*;

    #[test]
    fn a_late_exit_does_not_clear_the_newly_hovered_message() {
        let a = MessageId("a".into());
        let b = MessageId("b".into());
        // Moving up: b (earlier in the tree) enters before a exits, so a's exit comes second.
        let mut hovered = Some(b.clone());
        unhover(&mut hovered, &a);
        assert_eq!(hovered, Some(b.clone()));
        unhover(&mut hovered, &b);
        assert_eq!(hovered, None);
    }
}

#[cfg(test)]
mod retry_tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::BackendError;
    use crate::mock::MockBackend;
    use crate::refresh::{Part, RETRY_FIRST};

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        app
    }

    #[test]
    fn a_partial_list_of_communities_is_shown_and_listed_again() {
        let mut app = app();
        let _ = app.update(Msg::Listed(Err(BackendError("no space list".into()))));
        let chat = app.chat.as_ref().unwrap();
        assert!(!chat.communities.is_empty(), "what was read shows");
        let due = app.retries.due(crate::backend::now_ms() + RETRY_FIRST);
        assert!(due.contains(&Part::Communities), "{due:?}");
    }

    #[test]
    fn a_retry_asks_for_each_noted_part() {
        let mut app = app();
        let chat = app.chat.as_mut().unwrap();
        let community = CommunityId::new("g1");
        chat.set_communities(vec![crate::backend::Community {
            id: community.clone(),
            name: "One".into(),
            icon: None,
            banner: None,
            description: String::new(),
            host: String::new(),
        }]);
        chat.set_dms(vec![crate::backend::DmChannel {
            host: None,
            id: ChannelId::new("d1"),
            participants: vec![],
            group: false,
            name: None,
            unread: 0,
            last_activity: 0,
            status: crate::backend::DmStatus::Open,
            pending: vec![],
            my_persona: None,
        }]);
        let channel = ChannelId::new("d1");
        chat.on_page(
            &channel,
            crate::backend::MessagePage {
                messages: vec![],
                has_more: false,
            },
            false,
        );
        let _ = chat.resync(None);
        chat.catch_up_failed(&channel);
        for part in [
            Part::CatchUp(channel.clone()),
            Part::Threads(channel),
            Part::Community(community),
            Part::Communities,
            Part::Dms,
            Part::Rail,
            Part::Pins,
        ] {
            app.retries.failed(part.clone(), 0);
            let task = app.retry_loads(crate::backend::Millis::MAX);
            assert!(task.units() >= 1, "nothing asked for {part:?}");
            app.retries.ok(&part);
        }
    }

    #[test]
    fn what_could_not_be_loaded_again_is_tried_again() {
        let mut app = app();
        let channel = ChannelId::new("c1");
        let community = CommunityId::new("g1");
        let failed = || BackendError("down".into());
        let _ = app.update(Msg::CaughtUp {
            channel: channel.clone(),
            result: Err(failed()),
        });
        let _ = app.update(Msg::DetailFailed(community.clone(), failed()));
        let _ = app.update(Msg::DmsLoaded(Err(failed())));
        let _ = app.update(Msg::RailLoaded(Err(failed())));
        let _ = app.update(Msg::PinnedChannelsLoaded(Err(failed())));
        let due = app.retries.due(crate::backend::now_ms() + RETRY_FIRST);
        for part in [
            Part::CatchUp(channel),
            Part::Community(community),
            Part::Dms,
            Part::Rail,
            Part::Pins,
        ] {
            assert!(due.contains(&part), "{part:?} in {due:?}");
        }
    }

    #[test]
    fn a_request_goes_when_its_conversation_is_listed() {
        let mut app = app();
        let request = |id: &str, channel: &str| crate::backend::DmRequestInfo {
            id: id.into(),
            from: crate::backend::User {
                id: "eve@e.test".into(),
                name: "Eve".into(),
                handle: "eve@e.test".into(),
                presence: crate::backend::Presence::Offline,
                status: crate::status::UserStatus::default(),
                avatar: None,
                bot: false,
                persona: None,
            },
            channel: ChannelId::new(channel),
            group: false,
            server: None,
            text: None,
            ignored: false,
            created_at: 0,
        };
        let _ = app.update(Msg::RequestsLoaded(Ok(vec![
            request("1", "d1"),
            request("2", "d2"),
        ])));
        let _ = app.update(Msg::DmsLoaded(Ok(vec![crate::backend::DmChannel {
            host: None,
            id: ChannelId::new("d1"),
            participants: Vec::new(),
            group: false,
            name: None,
            unread: 0,
            last_activity: 0,
            status: crate::backend::DmStatus::Open,
            pending: vec![],
            my_persona: None,
        }])));
        let left: Vec<&str> = app.dm_requests.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(left, ["2"]);
    }

    #[test]
    fn a_conversation_that_could_not_be_loaded_is_tried_again() {
        let mut app = app();
        let channel = ChannelId::new("c1");
        let _ = app.update(Msg::Page {
            channel: channel.clone(),
            older: false,
            result: Err(BackendError("down".into())),
        });
        let due = app.retries.due(crate::backend::now_ms() + RETRY_FIRST);
        assert!(due.contains(&Part::Page(channel)), "{due:?}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::{Delivery, DmChannel, DmStatus, Message};
    use crate::mock::MockBackend;
    use crate::state::Chat;

    fn msg(channel: &str, id: &str) -> Message {
        Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id: MessageId::new(id),
            channel: ChannelId::new(channel),
            author: crate::mock::seed_user().id,
            content: id.into(),
            timestamp: 1,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            delivery: Delivery::Sent,
            device: None,
            sticker: None,
            thread: None,
            webhook: None,
            command: None,
        }
    }

    /// The main chat on DM "a", DM "b" in a lane beside it with one message loaded.
    fn beside() -> (App, ChannelId) {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = Chat::new(crate::mock::seed_user());
        chat.set_dms(
            ["a", "b"]
                .map(|id| DmChannel {
                    host: None,
                    id: ChannelId::new(id),
                    participants: vec![],
                    group: false,
                    name: Some(id.into()),
                    unread: 0,
                    last_activity: 0,
                    status: DmStatus::Open,
                    pending: vec![],
                    my_persona: None,
                })
                .into(),
        );
        app.chat = Some(chat);
        app.lane_memory = crate::lanes::Memory::default();
        app.pending_extras.clear();
        let _ = app.update(Msg::SelectDm(ChannelId::new("a")));
        let _ = app.update(Msg::OpenBeside(Nav::Dm(ChannelId::new("b"))));
        let b = ChannelId::new("b");
        let page = MessagePage {
            messages: vec![msg("b", "m1")],
            has_more: true,
        };
        let _ = app.chat.as_mut().unwrap().on_page(&b, page, false);
        (app, b)
    }

    fn around(id: &str) -> AroundPage {
        AroundPage {
            messages: vec![msg("b", id), msg("b", "later")],
            has_older: true,
            has_newer: true,
        }
    }

    fn lit(app: &App, c: &ChannelId) -> Option<MessageId> {
        let tl = app.chat.as_ref().unwrap().timeline(c)?;
        tl.highlighted(app.now).cloned()
    }

    #[test]
    fn a_quote_beside_jumps_to_the_loaded_message_there() {
        let (mut app, b) = beside();
        let task = app.update(Msg::Locate(JumpMsg::In(b.clone(), MessageId::new("m1"))));
        assert_eq!(lit(&app, &b), Some(MessageId::new("m1")));
        assert!(task.units() > 0);
        assert!(app.toast.is_none());
    }

    #[test]
    fn a_quote_beside_loads_around_a_message_that_is_not_there() {
        let (mut app, b) = beside();
        let id = MessageId::new("old");
        let task = app.update(Msg::Locate(JumpMsg::In(b.clone(), id.clone())));
        assert!(task.units() > 0);
        assert!(app.toast.is_none());
        let task = app.update(Msg::Locate(JumpMsg::Around {
            channel: b.clone(),
            id: id.clone(),
            result: Ok(around("old")),
        }));
        assert_eq!(lit(&app, &b), Some(id));
        assert!(task.units() > 0);
        assert!(app.toast.is_none());
    }

    #[test]
    fn the_lane_goes_back_to_its_own_present() {
        let (mut app, b) = beside();
        let task = app.update(Msg::Locate(JumpMsg::Present(b.clone())));
        assert!(task.units() > 0);
        let page = MessagePage {
            messages: vec![msg("b", "newest")],
            has_more: true,
        };
        let _ = app.update(Msg::Locate(JumpMsg::PresentLoaded(b.clone(), Ok(page))));
        let tl = app.chat.as_ref().unwrap().timeline(&b).unwrap();
        assert_eq!(tl.messages[0].id, MessageId::new("newest"));
    }

    fn picture_arrives(app: &mut App) -> usize {
        app.update(Msg::ImageLoaded("x".into(), Err("none".into())))
            .units()
    }

    #[test]
    fn a_picture_that_loads_after_a_jump_keeps_the_message_in_place() {
        let (mut app, b) = beside();
        let before = picture_arrives(&mut app);
        let _ = app.update(Msg::Locate(JumpMsg::In(b.clone(), MessageId::new("m1"))));
        assert_eq!(app.held, Some((b, MessageId::new("m1"))));
        assert_eq!(picture_arrives(&mut app), before + 1);
        // Until the user scrolls.
        let _ = app.update(Msg::ReleaseHold);
        assert_eq!(picture_arrives(&mut app), before);
    }

    #[test]
    fn the_place_is_not_held_in_a_chat_that_left_or_went_back_to_the_present() {
        let (mut app, b) = beside();
        let jump = Msg::Locate(JumpMsg::In(b.clone(), MessageId::new("m1")));
        let _ = app.update(jump.clone());
        let _ = app.update(Msg::Locate(JumpMsg::Present(b.clone())));
        assert!(app.held.is_none());
        let _ = app.update(jump);
        let lane = app.extras.list[0].id;
        app.close_extra(lane);
        let _ = app.update(Msg::Ignored(Ok(())));
        assert!(app.held.is_none());
    }
}
