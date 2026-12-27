// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Voice messages: joining and leaving, the call panel's buttons, the video grid, the device
//! pickers and the moderator actions. The state and its rules are in [`crate::voice`], the
//! widgets in [`crate::view_voice`].

use iced::Task;

use super::*;
use crate::callwatch::{LEFT_WAIT, Step, Talk, UNANSWERED_WAIT};
use crate::voice::{VoiceItem, VoiceMsg};

impl App {
    /// Reads the backend's voice state again and tells it which layers to send.
    pub(crate) fn voice_refresh(&mut self) -> Task<Msg> {
        if !self.backend.voice_available() {
            return Task::none();
        }
        let (w, h) = self.call_size();
        let before = std::mem::take(&mut self.voice.snap.rings);
        let ended: Vec<ChannelId> = self
            .voice
            .snap
            .calls
            .iter()
            .map(|c| c.channel.clone())
            .collect();
        let mut snap = self.backend.voice_snapshot();
        // A call from a blocked person does not ring. Until the list is known, it does.
        if let Some(chat) = &self.chat {
            snap.rings.retain(|r| !chat.is_blocked(&r.from));
        }
        // A DM call is named for the conversation.
        if let (Some(ch), Some(chat)) = (&snap.channel, &self.chat) {
            if let Some(dm) = chat.dm(ch) {
                snap.channel_name = dm.title();
            }
        }
        // Who is in a call is named as the call's place shows them (a persona there).
        if let Some(chat) = &self.chat {
            chat.name_participants(&mut snap);
        }
        // A call that is no longer live has a record now: ask for the DM's records again.
        for ch in ended {
            if !snap.calls.iter().any(|c| c.channel == ch) {
                self.voice.records_asked.remove(&ch);
            }
        }
        let after = snap.rings.clone();
        if let Some(choices) = self.voice.apply(snap, w, h) {
            self.backend.voice_subscribe(choices);
        }
        self.ring_changed(&before, &after);
        Task::batch([self.watch_call(), self.upload_frames()])
    }

    /// Uploads the next frame of each large picture; until it is there the one before is drawn
    /// ([`crate::frames`]).
    fn upload_frames(&mut self) -> Task<Msg> {
        let now = std::time::Instant::now();
        let wanted = self.voice.frames.wanted(&self.voice.snap.tiles, now);
        Task::batch(wanted.into_iter().map(|(tile, picture)| {
            iced_runtime::image::allocate(picture.handle.clone())
                .map(move |r| Msg::Voice(VoiceMsg::Uploaded(tile.clone(), picture.clone(), r.ok())))
        }))
    }

    /// The conversation `channel` is, if it is one (not a voice channel).
    fn talk(&self, channel: &ChannelId) -> Option<Talk> {
        let dm = self.chat.as_ref()?.dm(channel)?;
        Some(Talk {
            group: dm.group,
            name: dm.title(),
        })
    }

    /// Follows the call this device rang or is in ([`crate::callwatch`]).
    fn watch_call(&mut self) -> Task<Msg> {
        let (Some(me), Some(channel)) = (
            self.chat.as_ref().map(|c| c.me.id.clone()),
            // Also once the host has taken this device out of the call: it may say why.
            self.voice
                .snap
                .channel
                .clone()
                .or_else(|| self.voice.watch.channel().cloned()),
        ) else {
            return Task::none();
        };
        let talk = self.talk(&channel);
        let steps = self.voice.watch.look(&self.voice.snap, &me, talk.as_ref());
        self.voice.snap.calling = self
            .voice
            .watch
            .calling_text(&self.voice.snap, talk.as_ref());
        let n = self.voice.join_n;
        Task::batch(steps.into_iter().map(|step| match step {
            Step::End(channel, text) => self.end_call(channel, text),
            Step::Gone(channel, user) => Task::perform(tokio::time::sleep(LEFT_WAIT), move |()| {
                Msg::Voice(VoiceMsg::LeftFor(n, channel.clone(), user.clone()))
            }),
        }))
    }

    /// Ends the call from here, and says why.
    fn end_call(&mut self, channel: ChannelId, text: String) -> Task<Msg> {
        self.voice.watch.end(&self.voice.snap, channel, text);
        self.voice.snap.calling = None;
        self.update_voice(VoiceMsg::Leave)
    }

    /// Notifications and the ring sound follow the rings: a new ring shows a notification (not
    /// a muted one), a ring that ended takes it back, and the sound plays while a loud ring is
    /// on screen.
    fn ring_changed(&self, before: &[crate::calls::Ring], after: &[crate::calls::Ring]) {
        let diff = crate::calls::ring_diff(before, after);
        for id in &diff.withdraw {
            self.notifier.withdraw(id);
        }
        for r in diff.show.iter().filter(|r| !r.muted) {
            let who = self
                .chat
                .as_ref()
                .map_or_else(|| "Someone".to_owned(), |c| c.caller_name(r));
            let group = self
                .chat
                .as_ref()
                .and_then(|c| c.dm(&r.channel))
                .filter(|d| d.group)
                .map(crate::backend::DmChannel::title);
            self.notifier.show(
                &r.call_id,
                &format!("{who} is calling"),
                group.as_deref().unwrap_or("Incoming call"),
            );
        }
        if before.iter().any(|r| !r.muted) != after.iter().any(|r| !r.muted) {
            self.backend.ring_sound(after.iter().any(|r| !r.muted));
        }
    }

    /// The session is over (sign-out, an ended session): the call view, its full screen and what
    /// the last snapshot showed go with it, so the login screen starts clean.
    pub(super) fn end_call_ui(&mut self) -> Task<Msg> {
        self.stop_rings();
        self.voice.view = false;
        self.voice.snap = crate::voice::VoiceSnapshot::default();
        self.voice.frames = crate::frames::Frames::default();
        self.set_fullscreen(false)
    }

    /// Stops everything a ring does outside the window: the sound and the notifications. Used
    /// when the session ends.
    pub(super) fn stop_rings(&mut self) {
        for r in std::mem::take(&mut self.voice.snap.rings) {
            self.notifier.withdraw(&r.call_id);
        }
        self.backend.ring_sound(false);
    }

    /// Asks for the ended calls of the DM that is open: once until a call ends or the connection
    /// comes back, and again with a growing wait after a failure.
    pub(super) fn records_task(&mut self) -> Task<Msg> {
        let Some(dm) = self.chat.as_ref().and_then(|c| match &c.nav {
            crate::state::Nav::Dm(d) => Some(d.clone()),
            _ => None,
        }) else {
            return Task::none();
        };
        if !self.backend.voice_available() {
            return Task::none();
        }
        // After a failure the next try waits for its time (the tick calls this again).
        if self
            .voice
            .records_retry
            .get(&dm)
            .is_some_and(|(_, at)| std::time::Instant::now() < *at)
        {
            return Task::none();
        }
        if !self.voice.records_asked.insert(dm.clone()) {
            return Task::none();
        }
        self.voice.records_next += 1;
        let seq = self.voice.records_next;
        self.voice.records_seq.insert(dm.clone(), seq);
        let b = Arc::clone(&self.backend);
        Task::perform(
            async move { (dm.clone(), b.call_records(dm).await) },
            move |(d, r)| Msg::Voice(VoiceMsg::Records(d, seq, r)),
        )
    }

    /// What the call view's tiles fill now: the main area, which the call view takes whole (the
    /// window in full screen). An open rail folder column takes 72 more.
    pub(crate) fn call_size(&self) -> (f32, f32) {
        let window = crate::pointer::window();
        let folder = if self
            .chat
            .as_ref()
            .is_some_and(|c| c.rail.open_folder().is_some())
        {
            72.0
        } else {
            0.0
        };
        call_area(
            window,
            window.width - crate::lanes::CHROME + crate::lanes::ADD_W - folder,
            self.voice.fullscreen,
        )
    }

    fn voice_relayer(&mut self) {
        let (w, h) = self.call_size();
        if let Some(choices) = self.voice.relayer(w, h) {
            self.backend.voice_subscribe(choices);
        }
    }

    fn voice_task<F>(&self, f: F) -> Task<Msg>
    where
        F: for<'a> FnOnce(&'a dyn Backend) -> crate::backend::Fut<'a, ()> + Send + 'static,
    {
        let b = Arc::clone(&self.backend);
        Task::perform(async move { f(b.as_ref()).await }, |r| {
            Msg::Voice(VoiceMsg::Done(r))
        })
    }

    /// Keeps the call in step with the call view: the window leaves full screen when the view is
    /// gone, and the layers asked for follow what is on screen (the view or the preview).
    pub(crate) fn sync_voice(&mut self) -> Task<Msg> {
        let task = if self.voice.view {
            Task::none()
        } else {
            // The call ended without a local Leave, or another conversation was opened.
            self.set_fullscreen(false)
        };
        self.voice_relayer();
        task
    }

    /// The window goes fullscreen for the call view (the rail and sidebar give way), or back.
    pub(super) fn set_fullscreen(&mut self, on: bool) -> Task<Msg> {
        if self.voice.fullscreen == on {
            return Task::none();
        }
        self.voice.fullscreen = on;
        self.voice_relayer();
        let mode = if on {
            iced::window::Mode::Fullscreen
        } else {
            iced::window::Mode::Windowed
        };
        iced::window::latest().and_then(move |id| iced::window::set_mode(id, mode))
    }

    pub(super) fn update_voice(&mut self, msg: VoiceMsg) -> Task<Msg> {
        match msg {
            VoiceMsg::Join(channel) => {
                // Calling somebody: a conversation where no call goes on yet.
                let rings = self.talk(&channel).is_some()
                    && !self.voice.snap.calls.iter().any(|c| c.channel == channel);
                self.voice.watch.join(channel.clone(), rings);
                self.voice.joining = Some(channel.clone());
                self.voice.view = true;
                self.voice.menu = None;
                let b = Arc::clone(&self.backend);
                let chosen = self.voice.chosen.clone();
                self.voice.join_n += 1;
                self.voice.choice_n += 1;
                let (n, ticket) = (self.voice.join_n, self.voice.choice_n);
                Task::perform(
                    async move {
                        let _ = b.voice_set_devices(chosen, ticket).await;
                        b.voice_join(channel).await
                    },
                    move |r| Msg::Voice(VoiceMsg::JoinAnswer(n, r)),
                )
            }
            // The answer of a join that a newer one overtook changes nothing and says nothing.
            VoiceMsg::JoinAnswer(n, r) if n != self.voice.join_n => {
                let _ = r;
                Task::none()
            }
            VoiceMsg::Uploaded(tile, picture, allocation) => {
                self.voice.frames.uploaded(&tile, picture, allocation);
                self.upload_frames()
            }
            VoiceMsg::JoinAnswer(_, r) => self.update_voice(VoiceMsg::Joined(r)),
            VoiceMsg::Joined(r) => {
                let joined = self.voice.joining.take();
                let mut given_up = Task::none();
                if let Err(e) = r {
                    self.voice.view = false;
                    self.voice.watch.left();
                    self.toast_as(crate::theme::ToastKind::Error, e.0);
                } else if let Some(channel) = joined {
                    let n = self.voice.join_n;
                    given_up = Task::perform(tokio::time::sleep(UNANSWERED_WAIT), move |()| {
                        Msg::Voice(VoiceMsg::Unanswered(n, channel.clone()))
                    });
                }
                Task::batch([self.voice_refresh(), given_up])
            }
            VoiceMsg::Call(channel) => self.update_voice(VoiceMsg::Join(channel)),
            VoiceMsg::Accept(channel) => {
                let open = self.update_msg(Msg::SelectDm(channel.clone()));
                Task::batch([open, self.update_voice(VoiceMsg::Join(channel))])
            }
            VoiceMsg::Decline(channel) => {
                let b = Arc::clone(&self.backend);
                Task::perform(async move { b.call_decline(channel).await }, |r| {
                    Msg::Voice(VoiceMsg::Done(r))
                })
            }
            VoiceMsg::Records(channel, seq, r) => {
                // The answer to an older request must not replace a newer one's.
                if self.voice.records_seq.get(&channel) != Some(&seq) {
                    return Task::none();
                }
                if let Ok(list) = r {
                    self.voice.records_retry.remove(&channel);
                    self.voice.records.insert(channel, list);
                } else {
                    // Asked for again after 2, 4, ... at most 60 seconds.
                    let failed = self.voice.records_retry.get(&channel).map_or(0, |r| r.0) + 1;
                    let wait = 2_u64.saturating_pow(failed).min(60);
                    self.voice.records_asked.remove(&channel);
                    self.voice.records_retry.insert(
                        channel,
                        (
                            failed,
                            std::time::Instant::now() + std::time::Duration::from_secs(wait),
                        ),
                    );
                }
                Task::none()
            }
            VoiceMsg::Leave => {
                self.voice.watch.left();
                self.voice.view = false;
                let back = self.set_fullscreen(false);
                Task::batch([back, self.voice_task(|b| b.voice_leave())])
            }
            VoiceMsg::Fullscreen => {
                let on = !self.voice.fullscreen;
                self.set_fullscreen(on)
            }
            VoiceMsg::PreviewPress => {
                let window = crate::pointer::window();
                let origin = self.voice.preview_origin(window);
                self.voice.preview_press(crate::pointer::position(), origin);
                Task::none()
            }
            VoiceMsg::PreviewMove(p) => {
                self.voice.preview_move(p, crate::pointer::window());
                Task::none()
            }
            VoiceMsg::PreviewRelease => {
                if self.voice.preview_release() == crate::voice::PreviewEnd::Click {
                    return self.update_voice(VoiceMsg::OpenView);
                }
                Task::none()
            }
            VoiceMsg::LeftFor(n, channel, user) if n == self.voice.join_n => {
                let talk = self.talk(&channel);
                let step = self
                    .voice
                    .watch
                    .gone(&self.voice.snap, &channel, &user, talk.as_ref());
                match step {
                    Some(Step::End(channel, text)) => self.end_call(channel, text),
                    _ => Task::none(),
                }
            }
            VoiceMsg::Unanswered(n, channel) if n == self.voice.join_n => {
                let talk = self.talk(&channel);
                match self.voice.watch.unanswered(&channel, talk.as_ref()) {
                    Some(Step::End(channel, text)) => self.end_call(channel, text),
                    _ => self.watch_call(),
                }
            }
            VoiceMsg::LeftFor(..) | VoiceMsg::Unanswered(..) => Task::none(),
            VoiceMsg::DismissNotice => {
                self.voice.watch.notice = None;
                Task::none()
            }
            VoiceMsg::Mute => {
                let (mute, deaf) = (self.voice.snap.self_mute, self.voice.snap.self_deaf);
                // Unmuting while deafened undeafens: nothing can be said while deaf.
                let (mute, deaf) = if deaf { (false, false) } else { (!mute, false) };
                self.voice_task(move |b| b.voice_set_self(mute, deaf))
            }
            VoiceMsg::Deafen => {
                let deaf = !self.voice.snap.self_deaf;
                let mute = self.voice.snap.self_mute;
                self.voice_task(move |b| b.voice_set_self(mute, deaf))
            }
            VoiceMsg::Camera => {
                let on = !self.voice.snap.camera;
                self.voice_task(move |b| b.voice_camera(on))
            }
            VoiceMsg::Screen => {
                let on = !self.voice.snap.screen;
                let audio = self.voice.share_audio;
                self.voice_task(move |b| b.voice_screen(on, audio))
            }
            VoiceMsg::ShareAudio => {
                self.voice.share_audio = !self.voice.share_audio;
                Task::none()
            }
            VoiceMsg::Done(r) => {
                if let Err(e) = r {
                    self.toast_as(crate::theme::ToastKind::Error, e.0);
                }
                self.voice_refresh()
            }
            VoiceMsg::OpenView => {
                self.voice.view = true;
                let follow = self.voice_refresh();
                self.voice_relayer();
                follow
            }
            VoiceMsg::Focus(f) => {
                self.voice.set_focus(f);
                self.voice_relayer();
                Task::none()
            }
            VoiceMsg::Devices => {
                self.voice.devices_open = !self.voice.devices_open;
                if !self.voice.devices_open {
                    return Task::none();
                }
                let b = Arc::clone(&self.backend);
                Task::perform(async move { b.voice_devices().await }, |r| {
                    Msg::Voice(VoiceMsg::DevicesLoaded(r))
                })
            }
            VoiceMsg::DevicesLoaded(r) => {
                match r {
                    Ok(d) => self.voice.devices = d,
                    Err(e) => self.toast_as(crate::theme::ToastKind::Error, e.0),
                }
                Task::none()
            }
            VoiceMsg::Choose(kind, id) => {
                // Shown at once; kept (and saved) only when the switch worked.
                *self.voice.chosen.of_mut(kind) = id;
                let chosen = self.voice.chosen.clone();
                self.voice.choice_n += 1;
                let ticket = self.voice.choice_n;
                let b = Arc::clone(&self.backend);
                Task::perform(
                    async move { b.voice_set_devices(chosen, ticket).await },
                    move |r| Msg::Voice(VoiceMsg::Chosen(ticket, r)),
                )
            }
            VoiceMsg::Chosen(ticket, r) => {
                match r {
                    Ok(switch) => {
                        if let Some(e) = switch.error {
                            self.toast_as(crate::theme::ToastKind::Error, e);
                        }
                        // Only the newest choice settles what is shown and saved: the devices
                        // the call really has (a failed one falls back to those).
                        if ticket == self.voice.choice_n {
                            self.voice.chosen = switch.in_use;
                            crate::prefs::save_voice_devices(&self.voice.chosen);
                        }
                    }
                    Err(e) => self.toast_as(crate::theme::ToastKind::Error, e.0),
                }
                self.voice_refresh()
            }
            VoiceMsg::ScreenVolume(conn, v) => {
                let (_, muted) = self
                    .voice
                    .snap
                    .screen_volume
                    .get(&conn)
                    .copied()
                    .unwrap_or((1.0, false));
                self.backend.voice_screen_volume(conn, v, muted);
                self.voice_refresh()
            }
            VoiceMsg::ScreenMute(conn) => {
                let (v, muted) = self
                    .voice
                    .snap
                    .screen_volume
                    .get(&conn)
                    .copied()
                    .unwrap_or((1.0, false));
                self.backend.voice_screen_volume(conn, v, !muted);
                self.voice_refresh()
            }
            VoiceMsg::Menu(m) => {
                self.voice.menu_at = crate::pointer::position();
                self.voice.menu = m;
                Task::none()
            }
            VoiceMsg::Moderate(channel, user, item) => {
                self.voice.menu = None;
                let room = self.voice.snap.rooms.get(&channel);
                let who = room.and_then(|r| r.iter().find(|m| m.user == user));
                let (muted, deaf) = who.map_or((false, false), |m| (m.server_muted, m.server_deaf));
                self.voice_task(move |b| match item {
                    VoiceItem::Mute => b.voice_moderate(channel, user, Some(!muted), None),
                    VoiceItem::Deafen => b.voice_moderate(channel, user, None, Some(!deaf)),
                    VoiceItem::Move { to, .. } => b.voice_move(channel, user, ChannelId::new(to)),
                    VoiceItem::Disconnect => b.voice_disconnect(channel, user),
                })
            }
        }
    }
}

/// The part of the window the call view's tiles fill: the main area's width (the window in full
/// screen) and the window less the header, the controls and the strip.
pub fn call_area(window: iced::Size, lane: f32, fullscreen: bool) -> (f32, f32) {
    let w = if fullscreen { window.width } else { lane };
    ((w - 20.0).max(300.0), (window.height - 140.0).max(240.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, LoginStatus};
    use crate::mock::MockBackend;
    use crate::mock_voice::{GAMES, LOUNGE};
    use crate::voice::Layer;

    async fn signed_in() -> (App, Arc<MockBackend>) {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let user = backend.start_login(None).await.unwrap();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedIn(user))));
        let list = backend.list_communities().await.unwrap();
        let detail = backend.community_detail(list[0].id.clone()).await.unwrap();
        app.chat.as_mut().unwrap().set_communities(list);
        app.chat.as_mut().unwrap().set_detail(detail);
        (app, backend)
    }

    #[tokio::test]
    async fn the_community_lists_its_voice_channels_apart_from_text() {
        let (app, _) = signed_in().await;
        let chat = app.chat.as_ref().unwrap();
        let d = chat.detail(
            chat.current_community()
                .unwrap_or(&CommunityId::new("g-hq")),
        );
        let d = d
            .or_else(|| chat.detail(&CommunityId::new("g-hq")))
            .unwrap();
        assert_eq!(
            d.voice.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["Lounge", "Games"]
        );
        assert!(
            d.categories
                .iter()
                .flat_map(|c| &c.channels)
                .all(|c| c.name != "Lounge")
        );
    }

    #[tokio::test]
    async fn joining_shows_the_call_panel_the_room_and_who_speaks() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let snap = &app.voice.snap;
        assert_eq!(snap.channel, Some(ChannelId::new(LOUNGE)));
        let p = crate::voice::panel(snap);
        assert_eq!(
            (p.title.as_str(), p.status.as_str()),
            ("Lounge", "Voice connected")
        );
        let room = &snap.rooms[&ChannelId::new(LOUNGE)];
        // Three people were there; I am the fourth, in join order.
        assert_eq!(room.len(), 4);
        assert!(room.last().unwrap().is_me);
        assert!(room.iter().any(|m| m.muted), "bob is muted");
        // The speaking ring follows ticks: ada speaks on some tick and not on others.
        let mut seen = std::collections::HashSet::new();
        for _ in 0..4 {
            b.events_tick_for_test();
            let _ = app.update(Msg::Event(crate::backend::Event::VoiceChanged));
            seen.insert(app.voice.snap.rooms[&ChannelId::new(LOUNGE)][0].speaking);
        }
        assert_eq!(seen.len(), 2, "ada's ring turns on and off");
    }

    #[tokio::test]
    async fn the_names_in_a_call_follow_the_members() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let room = ChannelId::new(LOUNGE);
        let who = app.voice.snap.rooms[&room][0].user.clone();
        let chat = app.chat.as_ref().unwrap();
        let crate::state::Nav::Channel(g, _) = chat.nav_of(&room) else {
            panic!("no community");
        };
        let mut detail = chat.detail(&g).unwrap().clone();
        let member = detail.members.iter_mut().find(|m| m.user == who);
        member.expect("a member").nick = Some("Countess".into());
        let _ = app.update(Msg::DetailLoaded(Ok(detail), false));
        assert_eq!(app.voice.snap.rooms[&room][0].name, "Countess");
    }

    #[tokio::test]
    async fn a_failed_join_says_so_and_stays_in_the_chat() {
        let (mut app, _) = signed_in().await;
        let _ = app.update(Msg::Voice(VoiceMsg::Join(ChannelId::new(LOUNGE))));
        assert!(app.voice.view && app.voice.joining.is_some());
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Err(BackendError(
            "No permission.".into(),
        )))));
        assert!(!app.voice.view && app.voice.joining.is_none());
        assert!(app.toast.is_some());
    }

    #[tokio::test]
    async fn joining_shows_the_voice_view_in_place_of_the_chat() {
        let (mut app, _) = signed_in().await;
        let _ = app.update(Msg::Voice(VoiceMsg::Join(ChannelId::new(LOUNGE))));
        assert!(app.voice.view);
        // A failed join takes it back to the chat.
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Err(BackendError("no".into())))));
        assert!(!app.voice.view);
    }

    #[tokio::test]
    async fn another_channel_hides_the_voice_view_and_shows_the_preview() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert!(app.voice.view && !app.voice.preview_shown());
        let _ = app.update(Msg::SelectChannel(
            CommunityId::new("g-hq"),
            ChannelId::new("g-hq-general"),
        ));
        assert!(!app.voice.view && app.voice.preview_shown());
        assert_eq!(
            app.voice.snap.channel,
            Some(ChannelId::new(LOUNGE)),
            "the call goes on"
        );
        // Selecting the voice channel again (the list's button) shows the view; so does a click on
        // the preview.
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert!(app.voice.view && !app.voice.preview_shown());
        let _ = app.update(Msg::NavBack);
        assert!(!app.voice.view && app.voice.preview_shown());
        let _ = app.update(Msg::Voice(VoiceMsg::PreviewPress));
        let _ = app.update(Msg::Voice(VoiceMsg::PreviewRelease));
        assert!(app.voice.view && !app.voice.preview_shown());
    }

    async fn in_view(app: &mut App, b: &MockBackend) {
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert!(app.voice.view);
    }

    #[tokio::test]
    async fn a_sidebar_click_with_channel_management_hides_the_view() {
        use crate::chanlayout::DragItem;
        let (mut app, b) = signed_in().await;
        let _ = app.update(Msg::SelectCommunity(CommunityId::new("g-hq")));
        in_view(&mut app, &b).await;
        let ch = DragItem::Channel(ChannelId::new("g-hq-general"));
        let _ = app.update(Msg::ChanDragPress(ch.clone()));
        let _ = app.update(Msg::ChanDragRelease(ch));
        assert!(!app.voice.view, "view still up");
        assert!(app.voice.preview_shown(), "no preview");
        assert_eq!(
            app.chat.as_ref().unwrap().current_channel(),
            Some(&ChannelId::new("g-hq-general"))
        );
    }

    #[tokio::test]
    async fn a_press_without_a_drag_still_joins_a_voice_channel_with_channel_management() {
        use crate::chanlayout::DragItem;
        let (mut app, _b) = signed_in().await;
        let _ = app.update(Msg::SelectCommunity(CommunityId::new("g-hq")));
        let ch = DragItem::Voice(ChannelId::new(LOUNGE));
        let _ = app.update(Msg::ChanDragPress(ch.clone()));
        let _ = app.update(Msg::ChanDragRelease(ch.clone()));
        assert_eq!(app.voice.joining, Some(ChannelId::new(LOUNGE)));
    }

    #[tokio::test]
    async fn a_dragged_voice_channel_shows_in_its_new_place_at_once() {
        use crate::chanlayout::{DragItem, DragRow};
        let (mut app, _b) = signed_in().await;
        let g = CommunityId::new("g-hq");
        let _ = app.update(Msg::SelectCommunity(g.clone()));
        let names = |app: &App| {
            let d = app.chat.as_ref().unwrap().detail(&g).unwrap();
            d.voice.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
        };
        let before = names(&app);
        let ids = app.chat.as_ref().unwrap().detail(&g).unwrap().voice.clone();
        let (lounge, games) = (ids[0].id.clone(), ids[1].id.clone());
        let item = DragItem::Voice(games);
        let _ = app.update(Msg::ChanDragPress(item.clone()));
        // The pointer of a test does not move: the press is made a drag by hand.
        app.chat
            .as_mut()
            .unwrap()
            .chan_drag
            .as_mut()
            .unwrap()
            .active = true;
        let _ = app.update(Msg::ChanDragHover(DragRow::Voice(lounge), true));
        let _ = app.update(Msg::ChanDragRelease(item));
        assert_eq!(names(&app), [before[1].clone(), before[0].clone()]);
        assert_eq!(app.voice.joining, None, "a drag joins nothing");

        // Refused: the old order is back at once, without waiting for a reload.
        let old = ids.clone();
        let refused = Err(crate::backend::BackendError("no".into()));
        let _ = app.update(Msg::VoiceOrderDone(g.clone(), old, refused));
        assert_eq!(names(&app), before);
    }

    #[tokio::test]
    async fn a_rail_click_hides_the_view() {
        use crate::rail::RailItem;
        let (mut app, b) = signed_in().await;
        in_view(&mut app, &b).await;
        let item = RailItem::Community(CommunityId::new("g-hq"));
        let _ = app.update(Msg::RailPress(item));
        let _ = app.update(Msg::RailRelease);
        assert!(!app.voice.view);
    }

    #[tokio::test]
    async fn leaving_returns_to_the_text_channel_behind_the_view() {
        let (mut app, b) = signed_in().await;
        let _ = app.update(Msg::SelectChannel(
            CommunityId::new("g-hq"),
            ChannelId::new("g-hq-random"),
        ));
        in_view(&mut app, &b).await;
        let _ = app.update(Msg::Voice(VoiceMsg::Leave));
        assert!(!app.voice.view);
        assert_eq!(
            app.chat.as_ref().unwrap().current_channel(),
            Some(&ChannelId::new("g-hq-random"))
        );
    }

    #[tokio::test]
    async fn back_from_the_view_only_closes_it() {
        let (mut app, b) = signed_in().await;
        let _ = app.update(Msg::SelectChannel(
            CommunityId::new("g-hq"),
            ChannelId::new("g-hq-random"),
        ));
        let _ = app.update(Msg::SelectChannel(
            CommunityId::new("g-hq"),
            ChannelId::new("g-hq-general"),
        ));
        in_view(&mut app, &b).await;
        let _ = app.update(Msg::NavBack);
        assert!(!app.voice.view);
        assert_eq!(
            app.chat.as_ref().unwrap().current_channel(),
            Some(&ChannelId::new("g-hq-general")),
            "no step back in the history"
        );
        let _ = app.update(Msg::NavBack);
        assert_eq!(
            app.chat.as_ref().unwrap().current_channel(),
            Some(&ChannelId::new("g-hq-random"))
        );
    }

    #[tokio::test]
    async fn layers_follow_what_is_on_screen() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        // Eve's camera is in the room. The chat is showing: only the small floating preview is.
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        assert!(app.voice.preview_shown());
        assert_eq!(b.voice_layers(), [("c-eve/camera".to_owned(), Layer::Q)]);
        // The call view opens: a layer is chosen. Focusing makes it the full one.
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert_ne!(b.voice_layers()[0].1, Layer::Off);
        let _ = app.update(Msg::Voice(VoiceMsg::Focus(Some("c-eve/camera".into()))));
        assert_eq!(b.voice_layers(), [("c-eve/camera".to_owned(), Layer::F)]);
        // Leaving ends the call view.
        b.voice_leave().await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Done(Ok(()))));
        assert!(!app.voice.view && app.voice.snap.channel.is_none());
    }

    #[tokio::test]
    async fn the_member_menu_opens_at_the_pointer() {
        let (mut app, _b) = signed_in().await;
        crate::pointer::moved(iced::Point::new(120.0, 340.0));
        let _ = app.update(Msg::Voice(VoiceMsg::Menu(Some((
            ChannelId::new(LOUNGE),
            UserId::new("u-ada"),
        )))));
        assert_eq!(app.voice.menu_at, iced::Point::new(120.0, 340.0));
    }

    #[tokio::test]
    async fn escape_closes_the_device_popover_and_the_member_menu_but_keeps_the_call_view() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        let _ = app.update(Msg::Voice(VoiceMsg::Devices));
        assert!(app.voice.devices_open);
        let _ = app.update(Msg::Escape);
        assert!(!app.voice.devices_open, "the popover closes");
        assert!(app.voice.view && app.voice.snap.channel.is_some());
        let _ = app.update(Msg::Voice(VoiceMsg::Menu(Some((
            ChannelId::new(LOUNGE),
            UserId::new("u-ada"),
        )))));
        assert!(app.voice.menu.is_some());
        let _ = app.update(Msg::Escape);
        assert!(app.voice.menu.is_none(), "the menu closes");
        assert!(app.voice.view);
        // A second Escape with nothing open does not leave the call.
        let _ = app.update(Msg::Escape);
        assert!(app.voice.view && app.voice.snap.channel.is_some());
    }

    #[tokio::test]
    async fn moderators_see_the_items_and_the_mock_applies_them() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let ada = UserId::new("u-ada");
        b.voice_moderate(ChannelId::new(LOUNGE), ada.clone(), Some(true), None)
            .await
            .unwrap();
        b.voice_move(
            ChannelId::new(LOUNGE),
            UserId::new("u-bob"),
            ChannelId::new(GAMES),
        )
        .await
        .unwrap();
        let _ = app.update(Msg::Event(crate::backend::Event::VoiceChanged));
        let rooms = &app.voice.snap.rooms;
        assert!(
            rooms[&ChannelId::new(LOUNGE)]
                .iter()
                .any(|m| m.user == ada && m.server_muted)
        );
        assert!(
            rooms[&ChannelId::new(GAMES)]
                .iter()
                .any(|m| m.user.0 == "u-bob")
        );
        // The menu on ada offers what the community's permissions allow (the mock user may all).
        let chat = app.chat.as_ref().unwrap();
        let d = chat.detail(&CommunityId::new("g-hq")).unwrap();
        let m = rooms[&ChannelId::new(LOUNGE)]
            .iter()
            .find(|m| m.user == ada)
            .unwrap();
        let s = crate::view_voice::subject(d, &ChannelId::new(LOUNGE), m);
        let labels: Vec<String> = crate::voice::voice_items(&s)
            .iter()
            .map(|i| crate::voice::voice_item_label(i, &s))
            .collect();
        assert_eq!(
            labels,
            [
                "Remove server mute",
                "Server deafen",
                "Move to Games",
                "Disconnect from voice"
            ]
        );
    }

    #[tokio::test]
    async fn device_choices_are_remembered_in_the_state() {
        let (mut app, _) = signed_in().await;
        let _ = app.update(Msg::Voice(VoiceMsg::Choose(
            crate::voice::DeviceKind::Mic,
            "m2".into(),
        )));
        assert_eq!(app.voice.chosen.mic, "m2");
        let _ = app.update(Msg::Voice(VoiceMsg::Choose(
            crate::voice::DeviceKind::Mic,
            String::new(),
        )));
        assert_eq!(app.voice.chosen.pick(&app.voice.chosen.mic), None);
        let _ = app.update(Msg::Voice(VoiceMsg::ShareAudio));
        assert!(!app.voice.share_audio);
    }

    // ---- DM calls (V1j2) ----

    use crate::callnotify::{Recording, Seen};
    use crate::calls::CallInfo;

    const DM: &str = "dm-ada";

    async fn with_dms() -> (App, Arc<MockBackend>, Arc<Recording>) {
        let (mut app, b) = signed_in().await;
        let dms = b.list_dms().await.unwrap();
        app.chat.as_mut().unwrap().set_dms(dms);
        let rec = Arc::new(Recording::default());
        app.notifier = rec.clone();
        (app, b, rec)
    }

    fn seen(rec: &Recording) -> Vec<Seen> {
        rec.0.lock().unwrap().clone()
    }

    fn event(app: &mut App) {
        let _ = app.update(Msg::Event(crate::backend::Event::VoiceChanged));
    }

    /// Calls Ada (nobody else is in the call yet), with the join the message started.
    async fn calling_ada() -> (App, Arc<MockBackend>) {
        let (mut app, b, _rec) = with_dms().await;
        let dm = ChannelId::new(DM);
        let _ = app.update(Msg::SelectDm(dm.clone()));
        let _ = app.update(Msg::Voice(VoiceMsg::Join(dm.clone())));
        b.voice_join(dm).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        (app, b)
    }

    fn status(app: &App) -> String {
        crate::voice::panel(&app.voice.snap).status
    }

    fn notice(app: &App) -> Option<&str> {
        app.voice.watch.notice.as_ref().map(|n| n.1.as_str())
    }

    #[tokio::test]
    async fn the_caller_sees_calling_and_then_the_end_with_a_line() {
        let (mut app, b) = calling_ada().await;
        assert_eq!(status(&app), "Calling Ada...");
        b.other_declines(DM, "ada");
        event(&mut app);
        assert_eq!(notice(&app), Some("Ada declined the call."));
        assert!(!app.voice.view);
        let _ = app.update(Msg::Voice(VoiceMsg::DismissNotice));
        assert_eq!(notice(&app), None);
    }

    #[tokio::test]
    async fn an_answered_call_ends_when_the_other_one_leaves_it() {
        let (mut app, b) = calling_ada().await;
        let dm = ChannelId::new(DM);
        b.other_joins(DM, "ada");
        event(&mut app);
        assert_eq!(status(&app), "Voice connected");
        let n = app.voice.join_n;
        // Given up only while nobody else came.
        let _ = app.update(Msg::Voice(VoiceMsg::Unanswered(n, dm.clone())));
        assert_eq!(notice(&app), None);
        b.other_leaves(DM, "ada", true);
        event(&mut app);
        assert_eq!(notice(&app), None, "not at once");
        let ada = UserId::new("u-ada");
        let _ = app.update(Msg::Voice(VoiceMsg::LeftFor(n, dm, ada)));
        assert_eq!(notice(&app), Some("Ada left the call."));
    }

    #[tokio::test]
    async fn a_call_nobody_answers_is_given_up_and_a_new_call_takes_the_line_away() {
        let (mut app, _b) = calling_ada().await;
        let dm = ChannelId::new(DM);
        let n = app.voice.join_n;
        let _ = app.update(Msg::Voice(VoiceMsg::Unanswered(n, dm.clone())));
        assert_eq!(notice(&app), Some("Ada did not answer."));
        let _ = app.update(Msg::Voice(VoiceMsg::Join(dm)));
        assert_eq!(notice(&app), None);
    }

    /// Calls `dm` (nobody else is in the call yet).
    async fn call(app: &mut App, b: &MockBackend, dm: &str) {
        let dm = ChannelId::new(dm);
        let _ = app.update(Msg::SelectDm(dm.clone()));
        let _ = app.update(Msg::Voice(VoiceMsg::Join(dm.clone())));
        b.voice_join(dm).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
    }

    #[tokio::test]
    async fn a_group_waits_for_others_when_the_ringing_stops_and_says_when_nobody_came() {
        let (mut app, b, _rec) = with_dms().await;
        call(&mut app, &b, "dm-trip").await;
        b.other_rung("dm-trip", "carol");
        event(&mut app);
        assert_eq!(status(&app), "Calling...");
        b.other_declines("dm-trip", "carol");
        event(&mut app);
        assert_eq!(status(&app), "Waiting for others");
        assert_eq!(notice(&app), None);
        // Given up after 65 s only between two.
        let n = app.voice.join_n;
        let trip = ChannelId::new("dm-trip");
        let _ = app.update(Msg::Voice(VoiceMsg::Unanswered(n, trip)));
        assert_eq!(status(&app), "Waiting for others");
        b.host_ends_call("dm-trip");
        event(&mut app);
        assert_eq!(notice(&app), Some("Nobody answered."));
        assert!(!app.voice.view);
    }

    #[tokio::test]
    async fn a_group_where_nothing_is_heard_of_the_ringing_waits_after_a_while() {
        let (mut app, b, _rec) = with_dms().await;
        call(&mut app, &b, "dm-trip").await;
        b.other_rung("dm-trip", "carol");
        event(&mut app);
        let n = app.voice.join_n;
        let trip = ChannelId::new("dm-trip");
        let _ = app.update(Msg::Voice(VoiceMsg::Unanswered(n, trip)));
        assert_eq!(status(&app), "Waiting for others");
        assert_eq!(app.voice.snap.channel, Some(ChannelId::new("dm-trip")));
    }

    // S5: what was made as a group stays one with one other person left.
    #[tokio::test]
    async fn a_group_with_one_other_person_left_is_called_as_a_group() {
        let (mut app, b, _rec) = with_dms().await;
        let mut dms = b.list_dms().await.unwrap();
        for d in &mut dms {
            if d.id.0 == "dm-trip" {
                d.participants.truncate(1);
            }
        }
        app.chat.as_mut().unwrap().set_dms(dms);
        call(&mut app, &b, "dm-trip").await;
        b.other_rung("dm-trip", "carol");
        event(&mut app);
        assert_eq!(status(&app), "Calling...");
        let chat = app.chat.as_ref().unwrap();
        let trip = ChannelId::new("dm-trip");
        assert_eq!(
            crate::view_lanes::ctx(chat, &trip, true),
            crate::lanes::Ctx::Group
        );
    }

    #[tokio::test]
    async fn a_ring_shows_a_card_a_notification_and_the_sound_until_it_is_declined() {
        let (mut app, b, rec) = with_dms().await;
        b.ring(DM, "u-ada", false);
        event(&mut app);
        assert_eq!(app.voice.snap.rings.len(), 1);
        assert!(
            crate::view_voice::incoming_overlay(&app).is_some(),
            "the card"
        );
        assert!(b.ring_sound_on(), "the ring sound plays");
        assert_eq!(
            seen(&rec),
            vec![Seen::Show {
                id: "call-1".into(),
                title: "Ada is calling".into(),
                body: "Incoming call".into(),
            }]
        );
        // The host re-rings: still one notification.
        event(&mut app);
        assert_eq!(seen(&rec).len(), 1);
        // Decline: the card, the sound and the notification go.
        let _ = app.update(Msg::Voice(VoiceMsg::Decline(ChannelId::new(DM))));
        b.call_decline(ChannelId::new(DM)).await.unwrap();
        event(&mut app);
        assert!(app.voice.snap.rings.is_empty());
        assert!(crate::view_voice::incoming_overlay(&app).is_none());
        assert!(!b.ring_sound_on());
        assert_eq!(seen(&rec).last(), Some(&Seen::Withdraw("call-1".into())));
    }

    #[tokio::test]
    async fn a_muted_ring_shows_the_card_but_makes_no_sound_and_no_notification() {
        let (mut app, b, rec) = with_dms().await;
        b.ring(DM, "u-ada", true);
        event(&mut app);
        assert!(crate::view_voice::incoming_overlay(&app).is_some());
        assert!(!b.ring_sound_on());
        assert!(seen(&rec).is_empty());
    }

    #[tokio::test]
    async fn accepting_opens_the_chat_joins_the_call_and_withdraws_the_notification() {
        let (mut app, b, rec) = with_dms().await;
        b.ring(DM, "u-ada", false);
        event(&mut app);
        let _ = app.update(Msg::Voice(VoiceMsg::Accept(ChannelId::new(DM))));
        // The join the message started has run in the backend once the task is done.
        b.voice_join(ChannelId::new(DM)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        assert_eq!(
            app.chat.as_ref().unwrap().nav,
            crate::state::Nav::Dm(ChannelId::new(DM))
        );
        assert_eq!(app.voice.snap.channel, Some(ChannelId::new(DM)));
        assert_eq!(crate::voice::panel(&app.voice.snap).title, "Ada");
        assert!(app.voice.snap.rings.is_empty() && !b.ring_sound_on());
        assert_eq!(seen(&rec).last(), Some(&Seen::Withdraw("call-1".into())));
    }

    #[tokio::test]
    async fn a_ring_that_runs_out_leaves_a_missed_call_line_in_the_chat() {
        let (mut app, b, rec) = with_dms().await;
        let dm = ChannelId::new(DM);
        let _ = app.update(Msg::SelectDm(dm.clone()));
        assert!(
            app.voice.records_asked.contains(&dm),
            "asked for the records once"
        );
        b.ring(DM, "u-ada", false);
        event(&mut app);
        b.ring_ends_unanswered(DM);
        // (The snapshot only, without the message loop that would ask again at once.)
        let _ = app.voice_refresh();
        assert!(app.voice.snap.rings.is_empty());
        assert_eq!(seen(&rec).last(), Some(&Seen::Withdraw("call-1".into())));
        assert!(
            !app.voice.records_asked.contains(&dm),
            "a call ended: the records are asked for again"
        );
        let records = b.call_records(dm.clone()).await.unwrap();
        let seq = app.voice.records_seq[&dm];
        let _ = app.update(Msg::Voice(VoiceMsg::Records(dm.clone(), seq, Ok(records))));
        let lines = crate::view_voice::call_lines_of(&app, app.chat.as_ref().unwrap(), &dm);
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["Missed call from Ada"]
        );
    }

    #[tokio::test]
    async fn signing_out_while_ringing_stops_the_sound_and_withdraws_the_notification() {
        let (mut app, b, rec) = with_dms().await;
        b.ring(DM, "u-ada", false);
        event(&mut app);
        assert!(b.ring_sound_on());
        let _ = app.update(Msg::SignedOut);
        assert!(!b.ring_sound_on(), "the ring sound stopped");
        assert!(app.voice.snap.rings.is_empty());
        assert_eq!(seen(&rec).last(), Some(&Seen::Withdraw("call-1".into())));
    }

    #[tokio::test]
    async fn signing_out_or_an_ended_session_closes_the_call_view_and_its_full_screen() {
        for end in [
            Msg::SignedOut,
            Msg::Event(crate::backend::Event::SessionEnded("bye".into())),
        ] {
            let (mut app, _b, _) = with_dms().await;
            app.voice.view = true;
            app.voice.fullscreen = true;
            app.voice.snap.channel = Some(ChannelId::new("vc"));
            let _ = app.update(end);
            assert!(!app.voice.view, "no call view on the login screen");
            assert!(!app.voice.fullscreen, "the window is not left full screen");
            assert_eq!(app.voice.snap.channel, None);
        }
    }

    #[tokio::test]
    async fn a_failed_records_fetch_is_asked_again_later_and_an_old_answer_is_ignored() {
        use crate::backend::BackendError;
        let (mut app, b, _) = with_dms().await;
        let dm = ChannelId::new(DM);
        let _ = app.update(Msg::SelectDm(dm.clone()));
        let seq1 = app.voice.records_seq[&dm];
        let _ = app.update(Msg::Voice(VoiceMsg::Records(
            dm.clone(),
            seq1,
            Err(BackendError("offline".into())),
        )));
        assert!(!app.voice.records_asked.contains(&dm), "to be asked again");
        // Not at once.
        let _ = app.records_task();
        assert!(!app.voice.records_asked.contains(&dm), "waits first");
        // When its time has come, it is asked for again (a new request number).
        app.voice.records_retry.get_mut(&dm).unwrap().1 = std::time::Instant::now();
        let _ = app.records_task();
        let seq2 = app.voice.records_seq[&dm];
        assert!(app.voice.records_asked.contains(&dm) && seq2 > seq1);
        // The newer answer arrives first; the older one after it changes nothing.
        let records = b.call_records(dm.clone()).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Records(dm.clone(), seq2, Ok(records))));
        let _ = app.update(Msg::Voice(VoiceMsg::Records(dm.clone(), seq1, Ok(vec![]))));
        assert_eq!(
            app.voice.records[&dm],
            b.call_records(dm.clone()).await.unwrap()
        );
    }

    #[tokio::test]
    async fn coming_back_online_asks_for_the_records_again() {
        let (mut app, _, _) = with_dms().await;
        let dm = ChannelId::new(DM);
        let _ = app.update(Msg::SelectDm(dm.clone()));
        assert!(app.voice.records_asked.contains(&dm));
        let _ = app.update(Msg::Event(crate::backend::Event::Resync(None)));
        assert!(app.voice.records_next >= 2, "asked again");
    }

    fn switch(mic: &str, error: Option<&str>) -> crate::voice::DeviceSwitch {
        crate::voice::DeviceSwitch {
            in_use: crate::voice::ChosenDevices {
                mic: mic.into(),
                ..Default::default()
            },
            error: error.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn a_device_that_did_not_open_is_not_kept_and_a_good_one_is_saved() {
        let (mut app, _) = signed_in().await;
        let kind = crate::voice::DeviceKind::Mic;
        let _ = app.update(Msg::Voice(VoiceMsg::Choose(kind, "m2".into())));
        assert_eq!(app.voice.chosen.mic, "m2", "shown at once");
        let _ = app.update(Msg::Voice(VoiceMsg::Chosen(
            1,
            Ok(switch("", Some("no such device"))),
        )));
        assert_eq!(
            app.voice.chosen.mic, "",
            "the old microphone is still in use"
        );
        let _ = app.update(Msg::Voice(VoiceMsg::Choose(kind, "m2".into())));
        let _ = app.update(Msg::Voice(VoiceMsg::Chosen(2, Ok(switch("m2", None)))));
        assert_eq!(app.voice.chosen.mic, "m2");
    }

    #[tokio::test]
    async fn two_quick_choices_end_on_the_one_that_worked_and_that_is_what_is_saved() {
        // CD9: choose A, then B at once. A fails (answered late), B works: B stays, and the
        // old device does not come back from A's rollback.
        let (mut app, _) = signed_in().await;
        let kind = crate::voice::DeviceKind::Mic;
        let _ = app.update(Msg::Voice(VoiceMsg::Choose(kind, "A".into())));
        let _ = app.update(Msg::Voice(VoiceMsg::Choose(kind, "B".into())));
        let _ = app.update(Msg::Voice(VoiceMsg::Chosen(1, Ok(switch("", None)))));
        assert_eq!(app.voice.chosen.mic, "B", "an older answer changes nothing");
        let _ = app.update(Msg::Voice(VoiceMsg::Chosen(2, Ok(switch("B", None)))));
        assert_eq!(app.voice.chosen.mic, "B");
        // The newest fails: it falls back to what the call really has (A worked meanwhile).
        let _ = app.update(Msg::Voice(VoiceMsg::Choose(kind, "C".into())));
        let _ = app.update(Msg::Voice(VoiceMsg::Chosen(
            3,
            Ok(switch("B", Some("busy"))),
        )));
        assert_eq!(app.voice.chosen.mic, "B");
    }

    #[tokio::test]
    async fn the_answer_of_an_overtaken_join_changes_nothing_and_shows_no_error() {
        let (mut app, _) = signed_in().await;
        let a = ChannelId::new("a");
        let _ = app.update(Msg::Voice(VoiceMsg::Join(a.clone())));
        let _ = app.update(Msg::Voice(VoiceMsg::Join(ChannelId::new("b"))));
        // The older join answers with an error: the view of the newer one stays, no toast.
        let _ = app.update(Msg::Voice(VoiceMsg::JoinAnswer(
            1,
            Err(crate::backend::BackendError("too late".into())),
        )));
        assert!(app.voice.view && app.voice.joining.is_some());
        assert!(app.toast.as_ref().is_none_or(|t| !t.0.contains("too late")));
    }

    #[tokio::test]
    async fn the_header_offers_a_call_then_join_while_one_goes_on_then_says_it_is_joined() {
        use crate::voice::{DmCall, dm_call};
        let (mut app, b, _) = with_dms().await;
        let dm = ChannelId::new(DM);
        assert_eq!(dm_call(&app.voice.snap, &dm), DmCall::Start);
        assert!(crate::view_voice::dm_call_control(&app, &dm).is_some());
        b.ring(DM, "u-ada", false);
        event(&mut app);
        assert_eq!(dm_call(&app.voice.snap, &dm), DmCall::Join);
        b.voice_join(dm.clone()).await.unwrap();
        event(&mut app);
        assert_eq!(dm_call(&app.voice.snap, &dm), DmCall::InCall);
        // Another DM is not affected.
        assert_eq!(
            dm_call(&app.voice.snap, &ChannelId::new("dm-bob")),
            DmCall::Start
        );
    }

    #[tokio::test]
    async fn leaving_a_call_that_i_started_ends_it_with_a_record_and_no_ring_for_me() {
        let (mut app, b, _) = with_dms().await;
        let dm = ChannelId::new(DM);
        b.voice_join(dm.clone()).await.unwrap();
        event(&mut app);
        assert_eq!(app.voice.snap.calls.len(), 1);
        b.voice_leave().await.unwrap();
        event(&mut app);
        assert!(app.voice.snap.calls.is_empty());
        let r: Vec<CallInfo> = b.call_records(dm).await.unwrap();
        assert_eq!(r.len(), 1);
    }

    #[tokio::test]
    async fn a_call_that_ends_by_itself_clears_view_and_fullscreen() {
        let (mut app, b) = signed_in().await;
        in_view(&mut app, &b).await;
        app.voice.fullscreen = true;
        // The peer hung up: the next snapshot has no channel.
        b.voice_leave().await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Done(Ok(()))));
        assert!(!app.voice.view && app.voice.snap.channel.is_none());
        assert!(!app.voice.fullscreen);
    }
}
