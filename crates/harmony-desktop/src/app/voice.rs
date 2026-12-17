// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Voice messages: joining and leaving, the call panel's buttons, the video grid, the device
//! pickers and the moderator actions. The state and its rules are in [`crate::voice`], the
//! widgets in [`crate::view_voice`].

use iced::Task;

use super::*;
use crate::voice::{VoiceItem, VoiceMsg};

impl App {
    /// Reads the backend's voice state again and tells it which layers to send.
    pub(super) fn voice_refresh(&mut self) {
        if !self.backend.voice_available() {
            return;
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
        // A DM call is named for the conversation.
        if let (Some(ch), Some(chat)) = (&snap.channel, &self.chat) {
            if let Some(dm) = chat.dm(ch) {
                snap.channel_name = dm.title();
            }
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
                .map_or_else(|| "Someone".to_owned(), |c| c.user_name(&r.from));
            let group = self
                .chat
                .as_ref()
                .and_then(|c| c.dm(&r.channel))
                .filter(|d| d.is_group())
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

    /// Asks for the ended calls of the DM that is open, once until a call ends.
    pub(super) fn records_task(&mut self) -> Task<Msg> {
        let Some(dm) = self.chat.as_ref().and_then(|c| match &c.nav {
            crate::state::Nav::Dm(d) => Some(d.clone()),
            _ => None,
        }) else {
            return Task::none();
        };
        if !self.backend.voice_available() || !self.voice.records_asked.insert(dm.clone()) {
            return Task::none();
        }
        let b = Arc::clone(&self.backend);
        Task::perform(
            async move { (dm.clone(), b.call_records(dm).await) },
            |(d, r)| Msg::Voice(VoiceMsg::Records(d, r)),
        )
    }

    /// What the call view's tiles fill now.
    pub(crate) fn call_size(&self) -> (f32, f32) {
        let window = crate::pointer::window();
        // The width actually drawn: short of room the lane may be narrower than its setting, and
        // expanded it takes the row.
        let lane = if self.lanes.voice_expanded() {
            window.width - crate::lanes::CHROME + crate::lanes::ADD_W
        } else {
            self.lanes
                .layout(Self::lane_room())
                .iter()
                .find(|p| p.lane == crate::lanes::Lane::Voice)
                .map_or(0.0, |p| {
                    if p.collapsed {
                        crate::lanes::STRIP
                    } else {
                        self.lanes.width(p.lane)
                    }
                })
        };
        call_area(window, lane, self.voice.fullscreen)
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

    /// Keeps the voice lane in step with the call view: open while it is, closed when it ends, and
    /// the layers asked for when the lane is hidden (folded or short of room) or shown again.
    pub(crate) fn sync_voice_lane(&mut self) -> Task<Msg> {
        let mut task = Task::none();
        if !self.voice.view {
            self.lanes.close(crate::lanes::Lane::Voice);
            // The call ended without a local Leave: the window leaves full screen too.
            task = self.set_fullscreen(false);
        } else if !self.lanes.is_open(crate::lanes::Lane::Voice) {
            self.lanes.open(crate::lanes::Lane::Voice);
        }
        let hidden = self.voice.view
            && !self.voice.fullscreen
            && !self
                .lanes
                .is_shown(crate::lanes::Lane::Voice, Self::lane_room());
        if self.voice.lane_hidden != hidden {
            self.voice.lane_hidden = hidden;
        }
        self.voice_relayer();
        task
    }

    /// The lane's close button: the view closes, the call goes on (the preview shows).
    pub(crate) fn close_voice_lane(&mut self) -> Task<Msg> {
        self.voice.view = false;
        self.lanes.restore_voice();
        self.voice_refresh();
        self.set_fullscreen(false)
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
                self.voice.joining = Some(channel.clone());
                self.voice.view = true;
                self.voice.menu = None;
                let b = Arc::clone(&self.backend);
                let chosen = self.voice.chosen.clone();
                Task::perform(
                    async move {
                        let _ = b.voice_set_devices(chosen).await;
                        b.voice_join(channel).await
                    },
                    |r| Msg::Voice(VoiceMsg::Joined(r)),
                )
            }
            VoiceMsg::Joined(r) => {
                self.voice.joining = None;
                if let Err(e) = r {
                    self.voice.view = false;
                    self.toast_as(crate::theme::ToastKind::Error, e.0);
                }
                self.voice_refresh();
                Task::none()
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
            VoiceMsg::Records(channel, r) => {
                match r {
                    Ok(list) => {
                        self.voice.records.insert(channel, list);
                    }
                    // Not asked for again until a call ends.
                    Err(_) => {}
                }
                Task::none()
            }
            VoiceMsg::Leave => {
                self.voice.view = false;
                self.lanes.restore_voice();
                let back = self.set_fullscreen(false);
                Task::batch([back, self.voice_task(|b| b.voice_leave())])
            }
            VoiceMsg::Fullscreen => {
                let on = !self.voice.fullscreen;
                self.set_fullscreen(on)
            }
            VoiceMsg::Expand => {
                self.lanes.toggle_voice_expanded();
                self.voice_relayer();
                Task::none()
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
                self.voice_refresh();
                Task::none()
            }
            VoiceMsg::OpenView => {
                self.voice.view = true;
                self.voice_refresh();
                self.voice_relayer();
                Task::none()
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
                let c = &mut self.voice.chosen;
                match kind {
                    crate::voice::DeviceKind::Mic => c.mic = id,
                    crate::voice::DeviceKind::Camera => c.camera = id,
                    crate::voice::DeviceKind::Speaker => c.speaker = id,
                }
                crate::prefs::save_voice_devices(&self.voice.chosen);
                let chosen = self.voice.chosen.clone();
                self.voice_task(move |b| b.voice_set_devices(chosen))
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
                self.voice_refresh();
                Task::none()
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
                self.voice_refresh();
                Task::none()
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

/// The part of the window the call view's tiles fill: the voice lane's width (the window in full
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
    async fn joining_opens_the_voice_lane_beside_the_chat() {
        use crate::lanes::Lane;
        let (mut app, _) = signed_in().await;
        let _ = app.update(Msg::Voice(VoiceMsg::Join(ChannelId::new(LOUNGE))));
        assert!(app.voice.view && app.lanes.is_open(Lane::Voice));
        // The members lane (and the chat) are still there.
        assert!(app.lanes.is_open(Lane::Members));
        // A failed join takes it back.
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Err(BackendError("no".into())))));
        assert!(!app.lanes.is_open(Lane::Voice));
    }

    #[tokio::test]
    async fn opening_a_channel_keeps_the_voice_lane_and_the_call() {
        use crate::lanes::Lane;
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert!(app.voice.view && app.lanes.is_open(Lane::Voice));
        let _ = app.update(Msg::SelectChannel(
            CommunityId::new("g-hq"),
            ChannelId::new("g-hq-general"),
        ));
        assert!(
            app.voice.view && app.lanes.is_open(Lane::Voice),
            "beside the new chat"
        );
        assert!(!app.voice.preview_shown(), "the lane shows the call");
        assert_eq!(app.voice.snap.channel, Some(ChannelId::new(LOUNGE)));
    }

    #[tokio::test]
    async fn closing_the_lane_leaves_the_preview_and_clicking_it_reopens_the_lane() {
        use crate::app::LaneMsg;
        use crate::lanes::Lane;
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert!(!app.voice.preview_shown());
        let _ = app.update(Msg::Lane(LaneMsg::Close(Lane::Voice)));
        assert!(!app.voice.view && !app.lanes.is_open(Lane::Voice));
        assert!(app.voice.snap.channel.is_some(), "still in the call");
        assert!(app.voice.preview_shown());
        // A click on the preview (press and release without moving).
        let _ = app.update(Msg::Voice(VoiceMsg::PreviewPress));
        let _ = app.update(Msg::Voice(VoiceMsg::PreviewRelease));
        assert!(app.voice.view && app.lanes.is_open(Lane::Voice));
        assert!(!app.voice.preview_shown());
    }

    #[tokio::test]
    async fn a_folded_voice_lane_shows_the_preview_and_asks_for_small_layers() {
        use crate::app::LaneMsg;
        use crate::lanes::Lane;
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert_ne!(b.voice_layers()[0].1, Layer::Q);
        let _ = app.update(Msg::Lane(LaneMsg::Collapse(Lane::Voice)));
        assert!(app.voice.preview_shown());
        assert_eq!(b.voice_layers(), [("c-eve/camera".to_owned(), Layer::Q)]);
        let _ = app.update(Msg::Lane(LaneMsg::Expand(Lane::Voice)));
        assert!(!app.voice.preview_shown());
        assert_ne!(b.voice_layers()[0].1, Layer::Q);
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
        app.voice_refresh();
        assert!(app.voice.snap.rings.is_empty());
        assert_eq!(seen(&rec).last(), Some(&Seen::Withdraw("call-1".into())));
        assert!(
            !app.voice.records_asked.contains(&dm),
            "a call ended: the records are asked for again"
        );
        let records = b.call_records(dm.clone()).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Records(dm.clone(), Ok(records))));
        let lines = crate::view_voice::call_lines_of(&app, app.chat.as_ref().unwrap(), &dm);
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["Missed call from Ada"]
        );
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
    async fn the_voice_lane_expands_and_restores_and_leaving_clears_it() {
        use crate::lanes::Lane;
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        let _ = app.update(Msg::Voice(VoiceMsg::Expand));
        assert!(app.lanes.voice_expanded());
        // Another conversation keeps it.
        let _ = app.update(Msg::SelectChannel(
            CommunityId::new("g-hq"),
            ChannelId::new("g-hq-general"),
        ));
        assert!(app.lanes.voice_expanded() && app.lanes.is_open(Lane::Voice));
        let _ = app.update(Msg::Voice(VoiceMsg::Expand));
        assert!(!app.lanes.voice_expanded());
        // Leaving, closing and collapsing end it.
        let _ = app.update(Msg::Voice(VoiceMsg::Expand));
        let _ = app.update(Msg::Voice(VoiceMsg::Leave));
        assert!(!app.lanes.voice_expanded());
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        let _ = app.update(Msg::Voice(VoiceMsg::Expand));
        assert!(app.lanes.voice_expanded());
        let _ = app.update(Msg::Lane(crate::app::LaneMsg::Collapse(Lane::Voice)));
        assert!(!app.lanes.voice_expanded());
        let _ = app.update(Msg::Lane(crate::app::LaneMsg::Expand(Lane::Voice)));
        let _ = app.update(Msg::Voice(VoiceMsg::Expand));
        let _ = app.update(Msg::Lane(crate::app::LaneMsg::Close(Lane::Voice)));
        assert!(!app.lanes.voice_expanded());
    }

    #[tokio::test]
    async fn a_call_that_ends_by_itself_clears_fullscreen_and_expanded() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        let _ = app.update(Msg::Voice(VoiceMsg::Expand));
        app.voice.fullscreen = true;
        // The peer hung up: the snapshot has no channel, the view is gone.
        app.voice.view = false;
        let _ = app.sync_voice_lane();
        assert!(!app.voice.fullscreen && !app.lanes.voice_expanded());
    }
}
