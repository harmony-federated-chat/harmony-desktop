// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Voice for the mock backend: two rooms with people in them, one of whom speaks now and then
//! and one with a camera (a test pattern), so the UI can be tried and screenshotted without a
//! server. This device can join, mute, turn its camera on and share its screen.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use crate::backend::{ChannelId, Event, UserId};
use crate::calls::{CallInfo, Ring};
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
    /// The live calls of the DMs, the rings on this device, the ended calls by DM, and whether
    /// the ring sound plays.
    calls: Vec<CallInfo>,
    /// Connections of others that left on purpose.
    left: Vec<crate::voice::LeftRoom>,
    ended: Vec<CallInfo>,
    rings: Vec<Ring>,
    records: HashMap<ChannelId, Vec<CallInfo>>,
    ring_sound: bool,
    next_call: u32,
    /// What the UI asked for last, for tests.
    layers: Vec<(String, crate::voice::Layer)>,
}

pub struct MockVoice(Mutex<Inner>);

/// A test pattern picture: colour bars with a moving stripe.
fn pattern((w, h): (u32, u32), seed: u8, t: u64) -> Picture {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    // Every row below the white edge is the same.
    for y in [0, 4] {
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
        let row = rgba[rgba.len() - (w * 4) as usize..].to_vec();
        let rows = if y == 0 { 4 } else { h - 4 };
        (1..rows).for_each(|_| rgba.extend_from_slice(&row));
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
            calls: vec![],
            left: vec![],
            ended: vec![],
            rings: vec![],
            records: HashMap::new(),
            ring_sound: false,
            next_call: 1,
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
                    picture: Some(pattern((320, 180), m.connection_id.len() as u8, v.ticks)),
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
                    // As large as a real one: iced draws large pictures in another way.
                    picture: Some(pattern((1920, 1080), 3, v.ticks)),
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
            rings: v.rings.clone(),
            calls: v.calls.clone(),
            left: v.left.clone(),
            ended: v.ended.clone(),
            ..VoiceSnapshot::default()
        }
    }

    /// Whether the ring sound plays now (tests).
    #[cfg(test)]
    pub fn ring_sound(&self) -> bool {
        self.lock().ring_sound
    }

    pub fn set_ring_sound(&self, on: bool) {
        self.lock().ring_sound = on;
    }

    /// `from` rings this account in `dm` (a test hook and the ringing screenshot).
    pub fn ring(&self, dm: &ChannelId, from: &UserId, muted: bool) {
        let mut v = self.lock();
        let id = format!("call-{}", v.next_call);
        v.next_call += 1;
        let call = CallInfo {
            id: id.clone(),
            channel: dm.clone(),
            started_by: from.clone(),
            started_at: crate::backend::now_ms(),
            ringing: vec![v.me.clone()],
            participants: vec![from.clone(), v.me.clone()],
            joined: vec![from.clone()],
            ..CallInfo::default()
        };
        v.calls.push(call);
        v.rings.push(Ring {
            call_id: id,
            channel: dm.clone(),
            from: from.clone(),
            muted,
        });
        v.dirty = true;
    }

    /// The caller gave up or the ring ran out: the ring stops and a missed call is on record.
    #[cfg(test)]
    pub fn ring_ends_unanswered(&self, dm: &ChannelId) {
        let mut v = self.lock();
        let me = v.me.clone();
        v.rings.retain(|r| &r.channel != dm);
        Self::end_call(&mut v, dm, |c| c.missed.push(me));
    }

    /// This account declines the ring in `dm`.
    pub fn decline(&self, dm: &ChannelId) {
        let mut v = self.lock();
        let me = v.me.clone();
        v.rings.retain(|r| &r.channel != dm);
        Self::end_call(&mut v, dm, |c| c.declined.push(me));
    }

    /// Ends the live call of `dm` into its records.
    fn end_call(v: &mut Inner, dm: &ChannelId, f: impl FnOnce(&mut CallInfo)) {
        if let Some(at) = v.calls.iter().position(|c| &c.channel == dm) {
            let mut c = v.calls.remove(at);
            c.ringing.clear();
            c.ended_at = Some(crate::backend::now_ms());
            f(&mut c);
            v.records.entry(dm.clone()).or_default().insert(0, c);
        }
        v.dirty = true;
    }

    /// `who` answers the call of `dm` (tests).
    #[cfg(test)]
    pub fn other_joins(&self, dm: &ChannelId, who: &str) {
        let mut v = self.lock();
        let user = UserId::new(format!("u-{who}"));
        if let Some(c) = v.calls.iter_mut().find(|c| &c.channel == dm) {
            c.joined.push(user);
        }
        v.rooms
            .entry(dm.clone())
            .or_default()
            .push(member(who, &format!("c-{who}"), 200));
    }

    /// `who` is gone from the call of `dm`: left, or (not `on_purpose`) lost (tests).
    #[cfg(test)]
    pub fn other_leaves(&self, dm: &ChannelId, who: &str, on_purpose: bool) {
        let mut v = self.lock();
        let connection_id = format!("c-{who}");
        if let Some(room) = v.rooms.get_mut(dm) {
            room.retain(|m| m.connection_id != connection_id);
        }
        if on_purpose {
            v.left.push(crate::voice::LeftRoom {
                channel: dm.clone(),
                connection_id,
                user: UserId::new(format!("u-{who}")),
            });
        }
    }

    /// `who` declines the call of `dm` (tests).
    #[cfg(test)]
    pub fn other_declines(&self, dm: &ChannelId, who: &str) {
        let mut v = self.lock();
        if let Some(c) = v.calls.iter_mut().find(|c| &c.channel == dm) {
            let who = UserId::new(format!("u-{who}"));
            c.ringing.retain(|u| *u != who);
            c.declined.push(who);
        }
    }

    /// The host rings `who` for the call of `dm` (tests).
    #[cfg(test)]
    pub fn other_rung(&self, dm: &ChannelId, who: &str) {
        let mut v = self.lock();
        if let Some(c) = v.calls.iter_mut().find(|c| &c.channel == dm) {
            c.ringing.push(UserId::new(format!("u-{who}")));
        }
    }

    /// The host ends the call of `dm`: this device's connection goes, and the call is told as
    /// over (tests).
    #[cfg(test)]
    pub fn host_ends_call(&self, dm: &ChannelId) {
        let mut v = self.lock();
        if let Some(i) = v.calls.iter().position(|c| &c.channel == dm) {
            let call = v.calls.remove(i);
            v.ended.push(call);
        }
        v.channel = None;
        v.rooms.remove(dm);
        v.dirty = true;
    }

    /// The ended calls of `dm`, newest first.
    pub fn records(&self, dm: &ChannelId) -> Vec<CallInfo> {
        self.lock().records.get(dm).cloned().unwrap_or_default()
    }

    /// Ended calls to look at in a screenshot: a five minute call and a missed one.
    pub fn seed_records(&self, dm: &ChannelId, other: &UserId) {
        let mut v = self.lock();
        let me = v.me.clone();
        let now = crate::backend::now_ms();
        let base = CallInfo {
            channel: dm.clone(),
            participants: vec![other.clone(), me.clone()],
            ..CallInfo::default()
        };
        let talked = CallInfo {
            id: "seed-1".into(),
            started_by: other.clone(),
            started_at: now - 3_600_000,
            ended_at: Some(now - 3_600_000 + 5 * 60_000),
            joined: vec![other.clone(), me.clone()],
            ..base.clone()
        };
        let missed = CallInfo {
            id: "seed-2".into(),
            started_by: other.clone(),
            started_at: now - 600_000,
            ended_at: Some(now - 540_000),
            joined: vec![other.clone()],
            missed: vec![me],
            ..base
        };
        v.records.insert(dm.clone(), vec![missed, talked]);
        v.dirty = true;
    }

    pub fn join(&self, channel: ChannelId) {
        let mut v = self.lock();
        Self::leave_locked(&mut v);
        let me = v.me.clone();
        let (mute, deaf) = (v.self_mute, v.self_deaf);
        let dm = channel.0.starts_with("dm-");
        if dm {
            v.rooms.entry(channel.clone()).or_default();
            // Joining a DM starts its call, or answers the one that rings.
            v.rings.retain(|r| r.channel != channel);
            if let Some(call) = v.calls.iter_mut().find(|c| c.channel == channel) {
                call.ringing.retain(|u| *u != me);
                call.joined.push(me.clone());
            } else {
                let id = format!("call-{}", v.next_call);
                v.next_call += 1;
                v.calls.push(CallInfo {
                    id,
                    channel: channel.clone(),
                    started_by: me.clone(),
                    started_at: crate::backend::now_ms(),
                    participants: vec![me.clone()],
                    joined: vec![me.clone()],
                    ..CallInfo::default()
                });
            }
        }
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
            if ch.0.starts_with("dm-") {
                Self::end_call(v, &ch, |_| {});
            }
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
