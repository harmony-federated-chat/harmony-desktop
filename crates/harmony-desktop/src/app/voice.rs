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
        let size = crate::pointer::window();
        let (w, h) = call_area(size);
        let snap = self.backend.voice_snapshot();
        if let Some(choices) = self.voice.apply(snap, w, h) {
            self.backend.voice_subscribe(choices);
        }
    }

    fn voice_relayer(&mut self) {
        let (w, h) = call_area(crate::pointer::window());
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
            VoiceMsg::Leave => {
                self.voice.view = false;
                self.voice_task(|b| b.voice_leave())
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

/// The part of the window the call view's tiles fill (the window less the rail and sidebar).
pub fn call_area(window: iced::Size) -> (f32, f32) {
    (
        (window.width - 300.0).max(320.0),
        (window.height - 140.0).max(240.0),
    )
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
    async fn opening_a_channel_leaves_the_call_view_but_not_the_call() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        let _ = app.update(Msg::Voice(VoiceMsg::OpenView));
        assert!(app.voice.view);
        let _ = app.update(Msg::SelectChannel(
            CommunityId::new("g-hq"),
            ChannelId::new("g-hq-general"),
        ));
        assert!(!app.voice.view, "the chat is back");
        assert_eq!(
            app.voice.snap.channel,
            Some(ChannelId::new(LOUNGE)),
            "still in the call"
        );
    }

    #[tokio::test]
    async fn layers_follow_what_is_on_screen() {
        let (mut app, b) = signed_in().await;
        b.voice_join(ChannelId::new(LOUNGE)).await.unwrap();
        // Eve's camera is in the room. The chat is showing: nothing is watched, so it is paused.
        let _ = app.update(Msg::Voice(VoiceMsg::Joined(Ok(()))));
        assert_eq!(b.voice_layers(), [("c-eve/camera".to_owned(), Layer::Off)]);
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
}
