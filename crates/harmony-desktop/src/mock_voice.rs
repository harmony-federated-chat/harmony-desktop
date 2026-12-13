// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Voice for the mock backend: two rooms with people in them, one of whom speaks now and then
//! and one with a camera (a test pattern), so the UI can be tried and screenshotted without a
//! server. This device can join, mute, turn its camera on and share its screen.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use crate::backend::{ChannelId, Event, UserId};
use crate::voice::{
    CallPhase, MemberState, Picture, RoomExtras, TileKind, TileRef, VideoTile, VoiceSnapshot,
    room_members,
};

pub const LOUNGE: &str = "g-hq-lounge";
pub const GAMES: &str = "g-hq-games";

struct Inner {
    me: UserId,
    names: HashMap<UserId, String>,
    channel: Option<ChannelId>,
    self_mute: bool,
    self_deaf: bool,
    camera: bool,
    screen: bool,
    rooms: HashMap<ChannelId, Vec<MemberState>>,
    ticks: u64,
    dirty: bool,
    screen_volume: HashMap<String, (f32, bool)>,
    /// What the UI asked for last, for tests.
    layers: Vec<(String, crate::voice::Layer)>,
}

pub struct MockVoice(Mutex<Inner>);

/// A test pattern picture: colour bars with a moving stripe.
fn pattern(seed: u8, t: u64) -> Picture {
    let (w, h) = (320_u32, 180_u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let bar = x * 6 / w;
            let (r, g, b) = match (bar + u32::from(seed)) % 6 {
                0 => (200, 60, 60),
                1 => (60, 180, 80),
                2 => (60, 90, 200),
                3 => (210, 190, 60),
                4 => (170, 70, 190),
                _ => (60, 190, 190),
            };
            let stripe = (x + t as u32 * 4) % w < 8;
            let (r, g, b) = if stripe || y < 4 {
                (240, 240, 240)
            } else {
                (r, g, b)
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Picture::from_rgba(w, h, rgba)
}

fn member(user: &str, conn: &str, at: u64) -> MemberState {
    MemberState {
        user: UserId::new(format!("u-{user}")),
        connection_id: conn.to_owned(),
        joined_at: at,
        ..MemberState::default()
    }
}

impl MockVoice {
    pub fn new(me: UserId, users: &[(UserId, String)]) -> Self {
        let mut lounge = vec![
            member("ada", "c-ada", 1),
            member("bob", "c-bob", 2),
            member("eve", "c-eve", 3),
        ];
        lounge[1].self_mute = true;
        lounge[2].camera = true;
        let games = vec![member("carol", "c-carol", 4)];
        Self(Mutex::new(Inner {
            me,
            names: users.iter().cloned().collect(),
            channel: None,
            self_mute: false,
            self_deaf: false,
            camera: false,
            screen: false,
            rooms: HashMap::from([
                (ChannelId::new(LOUNGE), lounge),
                (ChannelId::new(GAMES), games),
            ]),
            ticks: 0,
            dirty: false,
            screen_volume: HashMap::new(),
            layers: vec![],
        }))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The layers the UI asked for last (tests).
    #[cfg(test)]
    pub fn layers(&self) -> Vec<(String, crate::voice::Layer)> {
        self.lock().layers.clone()
    }

    pub fn snapshot(&self) -> VoiceSnapshot {
        let v = self.lock();
        let name_of = |u: &UserId| v.names.get(u).cloned().unwrap_or_else(|| u.0.clone());
        let own = v.channel.as_ref().map(|_| "c-me".to_owned());
        let talking = if v.ticks % 4 < 2 {
            vec!["c-ada".to_owned()]
        } else {
            vec![]
        };
        let mut rooms = HashMap::new();
        for (ch, states) in &v.rooms {
            let extra = RoomExtras {
                own: own.clone().filter(|_| v.channel.as_ref() == Some(ch)),
                ..RoomExtras::default()
            };
            rooms.insert(ch.clone(), room_members(states, &talking, &name_of, &extra));
        }
        let mut tiles = vec![];
        if let Some(room) = v.channel.as_ref().and_then(|c| v.rooms.get(c)) {
            for m in room.iter().filter(|m| m.camera) {
                tiles.push(VideoTile {
                    tile: TileRef {
                        id: format!("{}/camera", m.connection_id),
                        kind: TileKind::Camera,
                        connection_id: m.connection_id.clone(),
                        local: m.connection_id == "c-me",
                    },
                    name: name_of(&m.user),
                    picture: Some(pattern(m.connection_id.len() as u8, v.ticks)),
                });
            }
            for m in room.iter().filter(|m| m.screen) {
                tiles.push(VideoTile {
                    tile: TileRef {
                        id: format!("{}/screen", m.connection_id),
                        kind: TileKind::Screen,
                        connection_id: m.connection_id.clone(),
                        local: m.connection_id == "c-me",
                    },
                    name: name_of(&m.user),
                    picture: Some(pattern(3, v.ticks)),
                });
            }
        }
        VoiceSnapshot {
            channel: v.channel.clone(),
            channel_name: v
                .channel
                .as_ref()
                .map(|c| if c.0 == LOUNGE { "Lounge" } else { "Games" }.to_owned())
                .unwrap_or_default(),
            phase: CallPhase::Connected,
            self_mute: v.self_mute,
            self_deaf: v.self_deaf,
            camera: v.camera,
            screen: v.screen,
            rooms,
            active: v.channel.is_some().then(|| "c-ada".to_owned()),
            tiles,
            screen_volume: v.screen_volume.clone(),
            ..VoiceSnapshot::default()
        }
    }

    pub fn join(&self, channel: ChannelId) {
        let mut v = self.lock();
        Self::leave_locked(&mut v);
        let me = v.me.clone();
        let (mute, deaf) = (v.self_mute, v.self_deaf);
        if let Some(room) = v.rooms.get_mut(&channel) {
            let mut m = member("", "c-me", 100);
            m.user = me;
            m.self_mute = mute || deaf;
            m.self_deaf = deaf;
            room.push(m);
            v.channel = Some(channel);
        }
        v.dirty = true;
    }

    fn leave_locked(v: &mut Inner) {
        if let Some(ch) = v.channel.take() {
            if let Some(room) = v.rooms.get_mut(&ch) {
                room.retain(|m| m.connection_id != "c-me");
            }
        }
        v.camera = false;
        v.screen = false;
        v.dirty = true;
    }

    pub fn leave(&self) {
        Self::leave_locked(&mut self.lock());
    }

    fn mine(v: &mut Inner, f: impl FnOnce(&mut MemberState)) {
        if let Some(m) = v
            .channel
            .clone()
            .and_then(|c| v.rooms.get_mut(&c))
            .and_then(|r| r.iter_mut().find(|m| m.connection_id == "c-me"))
        {
            f(m);
        }
        v.dirty = true;
    }

    pub fn set_self(&self, mute: bool, deaf: bool) {
        let mut v = self.lock();
        v.self_mute = mute;
        v.self_deaf = deaf;
        Self::mine(&mut v, |m| {
            m.self_mute = mute || deaf;
            m.self_deaf = deaf;
        });
    }

    pub fn camera(&self, on: bool) {
        let mut v = self.lock();
        v.camera = on;
        Self::mine(&mut v, |m| m.camera = on);
    }

    pub fn screen(&self, on: bool) {
        let mut v = self.lock();
        v.screen = on;
        Self::mine(&mut v, |m| m.screen = on);
    }

    pub fn subscribe(&self, choices: Vec<(String, crate::voice::Layer)>) {
        self.lock().layers = choices;
    }

    pub fn moderate(
        &self,
        channel: &ChannelId,
        user: &UserId,
        mute: Option<bool>,
        deaf: Option<bool>,
    ) {
        let mut v = self.lock();
        if let Some(m) = v
            .rooms
            .get_mut(channel)
            .and_then(|r| r.iter_mut().find(|m| &m.user == user))
        {
            if let Some(b) = mute {
                m.server_mute = b;
            }
            if let Some(b) = deaf {
                m.server_deaf = b;
            }
        }
        v.dirty = true;
    }

    pub fn move_to(&self, channel: &ChannelId, user: &UserId, to: &ChannelId) {
        let mut v = self.lock();
        let moved = v.rooms.get_mut(channel).and_then(|r| {
            let at = r.iter().position(|m| &m.user == user)?;
            Some(r.remove(at))
        });
        if let (Some(m), Some(room)) = (moved, v.rooms.get_mut(to)) {
            room.push(m);
        }
        v.dirty = true;
    }

    pub fn disconnect(&self, channel: &ChannelId, user: &UserId) {
        let mut v = self.lock();
        if let Some(r) = v.rooms.get_mut(channel) {
            r.retain(|m| &m.user != user);
        }
        v.dirty = true;
    }

    pub fn screen_volume(&self, connection: String, volume: f32, muted: bool) {
        let mut v = self.lock();
        v.screen_volume.insert(connection, (volume, muted));
        v.dirty = true;
    }

    /// Called every 400 ms: somebody speaks and stops, a picture moves.
    pub fn tick(&self) -> Vec<Event> {
        let mut v = self.lock();
        v.ticks += 1;
        let live = v.channel.is_some() || v.rooms.values().any(|r| !r.is_empty());
        if live || v.dirty {
            v.dirty = false;
            vec![Event::VoiceChanged]
        } else {
            vec![]
        }
    }
}
