// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Voice and video as the UI sees them (harmony-voice §2, §4.5, §4.6): who is in a room, what
//! the call panel says, which simulcast layer a tile asks for, how the grid is laid out. Pure
//! logic with no media engine or client library in it, so it is tested without a call; the
//! real backend fills a [`VoiceSnapshot`] from the engine and the client. Mirrors the web
//! client's `logic/voice.ts`.

use std::collections::HashMap;

use crate::backend::{ChannelId, UserId};

/// One participant's voice state, as the host reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberState {
    pub user: UserId,
    pub connection_id: String,
    pub joined_at: u64,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub server_mute: bool,
    pub server_deaf: bool,
    pub camera: bool,
    pub screen: bool,
}

/// A participant as the room list shows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomMember {
    pub user: UserId,
    pub connection_id: String,
    pub name: String,
    /// The speaking ring: the host says they speak and they are not muted.
    pub speaking: bool,
    pub muted: bool,
    pub deafened: bool,
    /// Muted by a moderator.
    pub server_muted: bool,
    pub server_deaf: bool,
    pub camera: bool,
    pub screen: bool,
    /// The SFrame source check failed repeatedly for their media (section 6.5).
    pub unverified: bool,
    pub is_me: bool,
}

/// What only this device knows: its connection and microphone level (§2.6), and the connections
/// whose media failed the source check (§6.5).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomExtras {
    pub own: Option<String>,
    pub own_speaking: bool,
    pub unverified: Vec<String>,
}

/// The participants in the order they joined. The speaking list holds connection ids (§2.6).
pub fn room_members(
    states: &[MemberState],
    speaking: &[String],
    name_of: &dyn Fn(&UserId) -> String,
    extra: &RoomExtras,
) -> Vec<RoomMember> {
    let mut sorted: Vec<&MemberState> = states.iter().collect();
    sorted.sort_by(|a, b| {
        (a.joined_at, &a.user.0, &a.connection_id).cmp(&(b.joined_at, &b.user.0, &b.connection_id))
    });
    sorted
        .into_iter()
        .map(|s| {
            let is_me = extra.own.as_deref() == Some(s.connection_id.as_str());
            let talking = speaking.contains(&s.connection_id) || (is_me && extra.own_speaking);
            let silent = s.self_mute || s.server_mute || s.self_deaf || s.server_deaf;
            RoomMember {
                user: s.user.clone(),
                connection_id: s.connection_id.clone(),
                name: name_of(&s.user),
                speaking: talking && !silent,
                muted: s.self_mute || s.server_mute,
                deafened: s.self_deaf || s.server_deaf,
                server_muted: s.server_mute,
                server_deaf: s.server_deaf,
                camera: s.camera,
                screen: s.screen,
                unverified: extra.unverified.contains(&s.connection_id),
                is_me,
            }
        })
        .collect()
}

/// The `PeerConnection` state (core's `MediaState`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MediaConn {
    #[default]
    New,
    Connecting,
    Connected,
    Disconnected,
    Failed,
    Closed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MediaStatus {
    pub state: MediaConn,
    /// The room's SFrame keys arrived.
    pub keys_ready: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CallPhase {
    #[default]
    Connecting,
    Connected,
    Reconnecting,
    Failed,
}

impl CallPhase {
    pub fn text(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting...",
            Self::Connected => "Voice connected",
            Self::Reconnecting => "Reconnecting...",
            Self::Failed => "Connection lost",
        }
    }
}

/// Media flows once the transport is up and the room's keys arrived (without keys nothing is
/// sent or readable, harmony-voice §6.4).
pub fn call_phase(s: MediaStatus) -> CallPhase {
    match s.state {
        MediaConn::Failed | MediaConn::Closed => CallPhase::Failed,
        MediaConn::Disconnected => CallPhase::Reconnecting,
        MediaConn::Connected if s.keys_ready => CallPhase::Connected,
        _ => CallPhase::Connecting,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Q,
    H,
    F,
    Off,
}

impl Layer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Q => "q",
            Self::H => "h",
            Self::F => "f",
            Self::Off => "off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileKind {
    Camera,
    Screen,
}

/// The simulcast layer for a tile by what is shown of it (§4.5): hidden ones are paused,
/// thumbnails get `q`, tiles `h`, big or focused ones `f`. A screen share has no `q`.
pub fn layer_for(kind: TileKind, width: f32, visible: bool, focused: bool) -> Layer {
    if !visible {
        Layer::Off
    } else if focused || width >= 640.0 {
        Layer::F
    } else if kind == TileKind::Camera && width <= 240.0 {
        Layer::Q
    } else {
        Layer::H
    }
}

/// A video tile as far as layer choice and arrangement care. Its id is
/// `<connection id>/<camera|screen>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileRef {
    pub id: String,
    pub kind: TileKind,
    pub connection_id: String,
    pub local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileSize {
    pub width: f32,
    pub visible: bool,
}

/// The layer for each received tile; one not laid out yet is paused.
pub fn layer_choices(
    tiles: &[TileRef],
    sizes: &HashMap<String, TileSize>,
    focus: Option<&str>,
) -> Vec<(String, Layer)> {
    tiles
        .iter()
        .filter(|t| !t.local)
        .map(|t| {
            let s = sizes.get(&t.id);
            let layer = layer_for(
                t.kind,
                s.map_or(0.0, |s| s.width),
                s.is_some_and(|s| s.visible),
                focus == Some(t.id.as_str()),
            );
            (t.id.clone(), layer)
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrangement {
    pub main: Option<String>,
    pub others: Vec<String>,
}

/// Speaker view: the big tile is the focused one, else a screen share, else the active speaker's
/// camera, else the first; the rest are thumbnails (§4.6).
pub fn arrange_tiles(tiles: &[TileRef], active: Option<&str>, focus: Option<&str>) -> Arrangement {
    let main = tiles
        .iter()
        .find(|t| focus == Some(t.id.as_str()))
        .or_else(|| tiles.iter().find(|t| t.kind == TileKind::Screen))
        .or_else(|| {
            tiles
                .iter()
                .find(|t| active == Some(t.connection_id.as_str()))
        })
        .or_else(|| tiles.first());
    Arrangement {
        main: main.map(|t| t.id.clone()),
        others: tiles
            .iter()
            .filter(|t| Some(&t.id) != main.map(|m| &m.id))
            .map(|t| t.id.clone())
            .collect(),
    }
}

/// Columns and rows of the grid for `n` tiles in an area of the given width/height ratio.
pub fn grid_dims(n: usize, aspect: f32) -> (usize, usize) {
    let n = n.max(1);
    let mut best = (n, 1);
    let mut best_score = f32::MAX;
    for cols in 1..=n {
        let rows = n.div_ceil(cols);
        // Tiles are about 4:3 with their name bar; prefer the layout whose cells are closest to that, then the fewest
        // empty cells.
        let cell = (aspect * rows as f32) / cols as f32;
        let score = (cell / 1.4).ln().abs() + (cols * rows - n) as f32 * 0.05;
        if score < best_score {
            best_score = score;
            best = (cols, rows);
        }
    }
    best
}

/// Space between the round pictures of a call without video (px).
pub const ROUND_GAP: f32 = 16.0;

/// How the people of a call without video are drawn: round pictures of `size` px, `cols` in a
/// row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundLayout {
    pub size: f32,
    pub cols: usize,
    pub scroll: bool,
}

impl RoundLayout {
    /// The room one person takes: the picture with its ring, and the name below.
    pub fn cell(size: f32) -> (f32, f32) {
        (size + 32.0, size + 48.0)
    }
}

/// The layout for `n` people in an area: few are large and more are smaller; the area scrolls
/// only when the smallest size does not fit.
pub fn round_layout(n: usize, width: f32, height: f32) -> RoundLayout {
    let most = match n {
        0..=2 => 128.0,
        3..=4 => 112.0,
        5..=9 => 96.0,
        10..=20 => 80.0,
        _ => 64.0,
    };
    let mut last = RoundLayout {
        size: 56.0,
        cols: 1,
        scroll: true,
    };
    for size in [128.0, 112.0, 96.0, 80.0, 64.0, 56.0] {
        if size > most {
            continue;
        }
        let (w, h) = RoundLayout::cell(size);
        let fit = (((width + ROUND_GAP) / (w + ROUND_GAP)) as usize).max(1);
        let rows = n.div_ceil(fit).max(1);
        last = RoundLayout {
            size,
            cols: n.div_ceil(rows).max(1),
            scroll: rows as f32 * (h + ROUND_GAP) - ROUND_GAP > height,
        };
        if !last.scroll {
            break;
        }
    }
    last
}

/// Someone in a voice room, and what the user may do to them (harmony-voice §2.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSubject {
    pub in_room: Option<String>,
    pub is_me: bool,
    pub mute: bool,
    pub deafen: bool,
    pub move_members: bool,
    pub server_muted: bool,
    pub server_deaf: bool,
    /// The community's voice channels (id, name).
    pub others: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceItem {
    Mute,
    Deafen,
    Move { to: String, name: String },
    Disconnect,
}

pub fn voice_items(s: &VoiceSubject) -> Vec<VoiceItem> {
    let Some(room) = &s.in_room else {
        return vec![];
    };
    if s.is_me {
        return vec![];
    }
    let mut out = vec![];
    if s.mute {
        out.push(VoiceItem::Mute);
    }
    if s.deafen {
        out.push(VoiceItem::Deafen);
    }
    if s.move_members {
        for (id, name) in &s.others {
            if id != room {
                out.push(VoiceItem::Move {
                    to: id.clone(),
                    name: name.clone(),
                });
            }
        }
        out.push(VoiceItem::Disconnect);
    }
    out
}

/// The menu line; mute and deafen say what they will do.
pub fn voice_item_label(i: &VoiceItem, s: &VoiceSubject) -> String {
    match i {
        VoiceItem::Mute if s.server_muted => "Remove server mute".into(),
        VoiceItem::Mute => "Server mute".into(),
        VoiceItem::Deafen if s.server_deaf => "Remove server deafen".into(),
        VoiceItem::Deafen => "Server deafen".into(),
        VoiceItem::Move { name, .. } => format!("Move to {name}"),
        VoiceItem::Disconnect => "Disconnect from voice".into(),
    }
}

/// Whether this device's own microphone is in use, from its level (RMS 0 to 1) over time: on
/// above a threshold, held a moment so it does not flicker (§2.6).
#[derive(Debug, Clone)]
pub struct SpeakingMeter {
    threshold: f32,
    hold_ms: u64,
    last_loud: Option<u64>,
}

impl SpeakingMeter {
    pub fn new(threshold: f32, hold_ms: u64) -> Self {
        Self {
            threshold,
            hold_ms,
            last_loud: None,
        }
    }

    pub fn push(&mut self, level: f32, now: u64) -> bool {
        if level >= self.threshold {
            self.last_loud = Some(now);
        }
        self.last_loud.is_some_and(|t| now - t <= self.hold_ms)
    }
}

/// Counts consecutive failed source checks per sender and track (§6.5, the SFU swapped
/// streams): after `limit` in a row a track is "not verified" until a good frame of that same
/// track arrives, so a sender's good audio does not hide swapped video.
#[derive(Debug, Clone)]
pub struct MismatchCounter {
    limit: u32,
    runs: HashMap<(String, String), u32>,
}

impl MismatchCounter {
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            runs: HashMap::new(),
        }
    }

    /// One failed frame of `who`'s `track`; true once that track is not verified.
    pub fn mismatch(&mut self, who: &str, track: &str) -> bool {
        let n = self
            .runs
            .entry((who.to_owned(), track.to_owned()))
            .or_default();
        *n += 1;
        *n >= self.limit
    }

    /// A good frame of `who`'s `track`; true if that track was not verified until now.
    pub fn ok(&mut self, who: &str, track: &str) -> bool {
        self.runs
            .remove(&(who.to_owned(), track.to_owned()))
            .is_some_and(|n| n >= self.limit)
    }

    /// The senders with a track that is not verified.
    pub fn bad(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .runs
            .iter()
            .filter(|(_, n)| **n >= self.limit)
            .map(|((who, _), _)| who.clone())
            .collect();
        v.sort();
        v.dedup();
        v
    }
}

/// What a device choice came to: the devices the call really has now (what a failed choice
/// falls back to) and, for the newest choice, why a device did not open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceSwitch {
    pub in_use: ChosenDevices,
    pub error: Option<String>,
}

/// The devices the user chose (empty: the default one).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChosenDevices {
    pub mic: String,
    pub camera: String,
    pub speaker: String,
}

impl ChosenDevices {
    pub fn to_json(&self) -> String {
        serde_json::json!({"mic": self.mic, "camera": self.camera, "speaker": self.speaker})
            .to_string()
    }

    /// Anything unreadable is "the default".
    pub fn parse(raw: &str) -> Self {
        let v: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
        let get = |k: &str| {
            v.get(k)
                .and_then(|s| s.as_str())
                .unwrap_or_default()
                .to_owned()
        };
        Self {
            mic: get("mic"),
            camera: get("camera"),
            speaker: get("speaker"),
        }
    }

    /// The choice of a kind of device.
    pub fn of_mut(&mut self, kind: DeviceKind) -> &mut String {
        match kind {
            DeviceKind::Mic => &mut self.mic,
            DeviceKind::Camera => &mut self.camera,
            DeviceKind::Speaker => &mut self.speaker,
        }
    }

    /// The id to pass to the engine for a choice: `None` for the default.
    pub fn pick<'a>(&self, choice: &'a str) -> Option<&'a str> {
        Some(choice).filter(|c| !c.is_empty())
    }
}

/// A new room's MLS group may still be on its way when the first member joins.
pub fn group_pending(error: &str) -> bool {
    error.contains("GroupPending") || error.contains("GROUP_PENDING")
}

/// Pauses between join attempts while the group is pending (ms).
pub const RETRY_JOIN: [u64; 10] = [100, 100, 200, 200, 300, 300, 500, 500, 1000, 1000];

/// A picture of a tile, ready to draw. A new frame is a new handle.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub handle: iced::widget::image::Handle,
}

impl Picture {
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            handle: iced::widget::image::Handle::from_rgba(width, height, rgba),
        }
    }
}

/// A video tile with its latest picture.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoTile {
    pub tile: TileRef,
    pub name: String,
    pub picture: Option<Picture>,
}

/// A device to choose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

/// The devices to choose from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceLists {
    pub mics: Vec<DeviceInfo>,
    pub cameras: Vec<DeviceInfo>,
    pub speakers: Vec<DeviceInfo>,
}

/// A connection that left its room on purpose (not one that was lost).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftRoom {
    pub channel: ChannelId,
    pub connection_id: String,
    pub user: UserId,
}

/// Everything the UI shows of voice, read from the backend whenever it says voice changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VoiceSnapshot {
    /// The voice channel this device is in.
    pub channel: Option<ChannelId>,
    pub channel_name: String,
    pub phase: CallPhase,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub camera: bool,
    pub screen: bool,
    /// A camera or share is opening (the picker or the device): the button waits.
    pub camera_starting: bool,
    pub screen_starting: bool,
    /// Whether this device shares its computer's sound with the screen.
    pub screen_audio: bool,
    /// Participants of every voice room, by channel.
    pub rooms: HashMap<ChannelId, Vec<RoomMember>>,
    /// The active speaker's connection (§2.6).
    pub active: Option<String>,
    pub tiles: Vec<VideoTile>,
    /// Volume of received screen audio, per sender connection (0 to 1.5, default 1).
    pub screen_volume: HashMap<String, (f32, bool)>,
    /// A problem to show in the panel (a failed camera or share).
    pub note: Option<String>,
    /// Incoming calls ringing this account now (§3.2).
    pub rings: Vec<crate::calls::Ring>,
    /// The live calls of this account's DMs (§8.2), to show "Join call".
    pub calls: Vec<crate::calls::CallInfo>,
    /// The connections that were last left on purpose, oldest first.
    pub left: Vec<LeftRoom>,
    /// The calls the host last told as over, oldest first.
    pub ended: Vec<crate::calls::CallInfo>,
    /// Set by the app while somebody is being called: it stands for the connection's state.
    pub calling: Option<String>,
}

/// The call panel: the words on each control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panel {
    pub title: String,
    pub status: String,
    pub mute: String,
    pub mute_on: bool,
    pub deafen: String,
    pub deafen_on: bool,
    pub camera: String,
    pub camera_on: bool,
    pub screen: String,
    pub screen_on: bool,
    /// The button waits: a start is under way and another press would be ignored.
    pub camera_starting: bool,
    pub screen_starting: bool,
}

pub fn panel(s: &VoiceSnapshot) -> Panel {
    let on = |flag: bool, off: &str, on: &str| (if flag { on } else { off }).to_owned();
    Panel {
        title: s.channel_name.clone(),
        status: match (&s.calling, s.phase) {
            (Some(calling), CallPhase::Connecting | CallPhase::Connected) => calling.clone(),
            _ => s.phase.text().to_owned(),
        },
        mute: on(s.self_mute || s.self_deaf, "Mute", "Unmute"),
        mute_on: s.self_mute || s.self_deaf,
        deafen: on(s.self_deaf, "Deafen", "Undeafen"),
        deafen_on: s.self_deaf,
        camera: if s.camera_starting {
            "Starting camera...".to_owned()
        } else {
            on(s.camera, "Turn camera on", "Turn camera off")
        },
        camera_on: s.camera,
        screen: if s.screen_starting {
            "Starting share...".to_owned()
        } else {
            on(s.screen, "Share your screen", "Stop sharing")
        },
        screen_on: s.screen,
        camera_starting: s.camera_starting,
        screen_starting: s.screen_starting,
    }
}

/// Space between grid tiles (px).
pub const GRID_GAP: f32 = 6.0;
/// Width of a thumbnail beside the main tile (px): small enough for the `q` layer.
pub const THUMB_W: f32 = 160.0;

/// The width each tile is shown at, by the area of the call view: in speaker view the main tile
/// fills the area and the others are thumbnails; otherwise the grid divides it. `speaker` says
/// whether there is a main tile (a focus, a screen share, or an active speaker with more than
/// one tile).
pub fn tile_sizes(
    tiles: &[TileRef],
    arrangement: &Arrangement,
    speaker: bool,
    width: f32,
    height: f32,
) -> HashMap<String, TileSize> {
    let mut out = HashMap::new();
    if speaker {
        for t in tiles {
            let w = if arrangement.main.as_deref() == Some(t.id.as_str()) {
                width
            } else {
                THUMB_W
            };
            out.insert(
                t.id.clone(),
                TileSize {
                    width: w,
                    visible: true,
                },
            );
        }
    } else {
        let (cols, _) = grid_dims(tiles.len(), width / height.max(1.0));
        let w = width / cols as f32 - GRID_GAP;
        for t in tiles {
            out.insert(
                t.id.clone(),
                TileSize {
                    width: w,
                    visible: true,
                },
            );
        }
    }
    out
}

pub const MENU_WIDTH: f32 = 200.0;

/// Top left corner of a menu card of `w` x `h` opened at `at`, kept inside `window`.
pub fn menu_origin(at: iced::Point, w: f32, h: f32, window: iced::Size) -> (f32, f32) {
    (
        at.x.min(window.width - w - 8.0).max(8.0),
        at.y.min(window.height - h - 8.0).max(8.0),
    )
}

/// The floating preview of the call over other pages: its size, and the gap kept to the edges.
pub const PREVIEW_W: f32 = 200.0;
pub const PREVIEW_H: f32 = 130.0;
pub const PREVIEW_GAP: f32 = 12.0;

/// Keeps a preview whose top left is `p` inside `window`.
pub fn clamp_preview(p: iced::Point, window: iced::Size) -> iced::Point {
    iced::Point::new(
        p.x.clamp(0.0, (window.width - PREVIEW_W).max(0.0)),
        p.y.clamp(0.0, (window.height - PREVIEW_H).max(0.0)),
    )
}

/// The people in the room without a camera picture: they get an avatar tile among the pictures.
pub fn avatar_members<'a>(tiles: &[VideoTile], members: &'a [RoomMember]) -> Vec<&'a RoomMember> {
    members
        .iter()
        .filter(|m| {
            !tiles
                .iter()
                .any(|t| t.tile.kind == TileKind::Camera && t.tile.connection_id == m.connection_id)
        })
        .collect()
}

/// A press on the preview that may turn into a drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewDrag {
    /// Where the pointer was in the preview.
    grab: iced::Vector,
    start: iced::Point,
    moved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewEnd {
    /// Released without moving: the user clicked it.
    Click,
    Moved,
}

/// The voice state of the app: the latest snapshot and what the user chose to look at.
#[derive(Debug, Clone)]
pub struct VoiceUi {
    pub snap: VoiceSnapshot,
    /// The frames the tiles draw.
    pub frames: crate::frames::Frames,
    /// The call view (the video grid) is open, as a lane beside the chat.
    pub view: bool,
    /// The tile the user made the big one.
    pub focus: Option<String>,
    /// The layers last sent to the backend.
    pub(crate) sent: Vec<(String, Layer)>,
    pub devices: DeviceLists,
    pub chosen: ChosenDevices,
    /// The devices popover is open.
    pub devices_open: bool,
    /// The moderator menu of a person in a room: (room, user).
    pub menu: Option<(ChannelId, UserId)>,
    /// Where the pointer was when the menu opened; the menu is drawn there.
    pub menu_at: iced::Point,
    /// A join is under way.
    pub joining: Option<ChannelId>,
    /// Who is being called, and why a call between two ended.
    pub watch: crate::callwatch::CallWatch,
    /// The joins and the device choices made so far, to tell the newest one's answer.
    pub join_n: u64,
    pub choice_n: u64,
    /// A screen share also shares the computer's sound.
    pub share_audio: bool,
    /// Where the user dragged the floating preview (its top left); none: the default corner.
    pub preview_at: Option<iced::Point>,
    pub preview_drag: Option<PreviewDrag>,
    /// The window is fullscreen for the call view.
    pub fullscreen: bool,
    /// The ended calls of each DM looked at, newest first (§3.4).
    pub records: HashMap<ChannelId, Vec<crate::calls::CallInfo>>,
    /// The DMs whose records were asked for and are still current.
    pub records_asked: std::collections::HashSet<ChannelId>,
    /// The number of the newest records request of each DM, and the last number given out.
    pub records_seq: HashMap<ChannelId, u64>,
    pub records_next: u64,
    /// A failed request of a DM: how many in a row failed, and when to try again.
    pub records_retry: HashMap<ChannelId, (u32, std::time::Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Mic,
    Camera,
    Speaker,
}

/// Messages of the voice UI.
#[derive(Debug, Clone)]
pub enum VoiceMsg {
    Join(ChannelId),
    Joined(Result<(), crate::backend::BackendError>),
    Leave,
    Mute,
    Deafen,
    Camera,
    Screen,
    ShareAudio,
    /// [`crate::callwatch::LEFT_WAIT`] after the other one left the call of join `n`.
    LeftFor(u64, ChannelId, UserId),
    /// The upload of a tile's frame ended; none: it failed.
    Uploaded(String, Picture, Option<iced_runtime::image::Allocation>),
    /// [`crate::callwatch::UNANSWERED_WAIT`] after join `n`.
    Unanswered(u64, ChannelId),
    /// Takes the line about an ended call away.
    DismissNotice,
    /// A call or setting change finished.
    Done(Result<(), crate::backend::BackendError>),
    /// Show the call view (the grid) in place of the chat.
    OpenView,
    /// The window goes fullscreen for the call view, or back.
    Fullscreen,
    /// A press on the floating preview, the pointer moving with it down, and the release.
    PreviewPress,
    PreviewMove(iced::Point),
    PreviewRelease,
    Focus(Option<String>),
    /// Opens or closes the device popover.
    Devices,
    DevicesLoaded(Result<DeviceLists, crate::backend::BackendError>),
    Choose(DeviceKind, String),
    ScreenVolume(String, f32),
    ScreenMute(String),
    Menu(Option<(ChannelId, UserId)>),
    Moderate(ChannelId, UserId, VoiceItem),
    /// Starts the call of a DM (rings the others), or joins the one that is going on.
    Call(ChannelId),
    /// Answers the ring in a DM: opens the chat and joins.
    Accept(ChannelId),
    /// Declines the ring in a DM.
    Decline(ChannelId),
    /// The ended calls of a DM arrived.
    /// The request is numbered: only the answer to the newest one counts.
    Records(
        ChannelId,
        u64,
        Result<Vec<crate::calls::CallInfo>, crate::backend::BackendError>,
    ),
    /// The backend answered a device choice (numbered in the order the user made them): what
    /// the call really has now, and why a device did not open.
    Chosen(u64, Result<DeviceSwitch, crate::backend::BackendError>),
    /// The answer to the join of that number; only the newest join's counts.
    JoinAnswer(u64, Result<(), crate::backend::BackendError>),
}

/// What the DM header's call control is: a button to start, one to join the call that is going
/// on, or a note that this device is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmCall {
    Start,
    Join,
    InCall,
}

pub fn dm_call(snap: &VoiceSnapshot, dm: &ChannelId) -> DmCall {
    if snap.channel.as_ref() == Some(dm) {
        DmCall::InCall
    } else if snap.calls.iter().any(|c| &c.channel == dm) {
        DmCall::Join
    } else {
        DmCall::Start
    }
}

impl Default for VoiceUi {
    fn default() -> Self {
        Self {
            snap: VoiceSnapshot::default(),
            frames: crate::frames::Frames::default(),
            view: false,
            focus: None,
            sent: vec![],
            devices: DeviceLists::default(),
            chosen: ChosenDevices::default(),
            devices_open: false,
            menu: None,
            menu_at: iced::Point::ORIGIN,
            joining: None,
            watch: crate::callwatch::CallWatch::default(),
            join_n: 0,
            choice_n: 0,
            share_audio: true,
            preview_at: None,
            preview_drag: None,
            fullscreen: false,
            records: HashMap::new(),
            records_asked: std::collections::HashSet::new(),
            records_seq: HashMap::new(),
            records_next: 0,
            records_retry: HashMap::new(),
        }
    }
}

impl VoiceUi {
    /// A small picture floats over the other pages while in a call with pictures (the share, else
    /// the speaker); clicking it opens the call view.
    pub fn preview_shown(&self) -> bool {
        !self.view && self.snap.channel.is_some() && !self.snap.tiles.is_empty()
    }

    /// The tile the preview shows: the main tile of the arrangement.
    pub fn preview_tile(&self) -> Option<&VideoTile> {
        let arr = self.arrangement();
        let id = arr.main.as_deref()?;
        self.snap.tiles.iter().find(|t| t.tile.id == id)
    }

    /// The preview's top left: where it was dragged to, else the top right corner.
    pub fn preview_origin(&self, window: iced::Size) -> iced::Point {
        self.preview_at.map_or_else(
            || iced::Point::new(window.width - PREVIEW_W - PREVIEW_GAP, PREVIEW_GAP + 48.0),
            // Kept in the window when it shrinks after the drag.
            |p| clamp_preview(p, window),
        )
    }

    /// A press on the preview at `pointer`, when the preview's top left is `origin`.
    pub fn preview_press(&mut self, pointer: iced::Point, origin: iced::Point) {
        self.preview_drag = Some(PreviewDrag {
            grab: pointer - origin,
            start: pointer,
            moved: false,
        });
    }

    pub fn preview_move(&mut self, pointer: iced::Point, window: iced::Size) {
        let Some(d) = self.preview_drag.as_mut() else {
            return;
        };
        if !d.moved && (pointer.x - d.start.x).hypot(pointer.y - d.start.y) < 4.0 {
            return;
        }
        d.moved = true;
        let grab = d.grab;
        self.preview_at = Some(clamp_preview(
            iced::Point::new(pointer.x - grab.x, pointer.y - grab.y),
            window,
        ));
    }

    pub fn preview_release(&mut self) -> PreviewEnd {
        match self.preview_drag.take() {
            Some(d) if d.moved => PreviewEnd::Moved,
            _ => PreviewEnd::Click,
        }
    }

    /// Whether the call view shows a main tile and thumbnails (speaker view) rather than a grid.
    pub fn speaker_view(&self) -> bool {
        self.focus.is_some()
            || self
                .snap
                .tiles
                .iter()
                .any(|t| t.tile.kind == TileKind::Screen)
    }

    pub fn tile_refs(&self) -> Vec<TileRef> {
        self.snap.tiles.iter().map(|t| t.tile.clone()).collect()
    }

    pub fn arrangement(&self) -> Arrangement {
        arrange_tiles(
            &self.tile_refs(),
            self.snap.active.as_deref(),
            self.focus.as_deref(),
        )
    }

    /// Takes a new snapshot; returns the layers to ask for when they changed.
    pub fn apply(
        &mut self,
        snap: VoiceSnapshot,
        width: f32,
        height: f32,
    ) -> Option<Vec<(String, Layer)>> {
        self.snap = snap;
        if self.snap.channel.is_none() {
            self.view = false;
        }
        if self
            .focus
            .as_ref()
            .is_some_and(|f| !self.snap.tiles.iter().any(|t| &t.tile.id == f))
        {
            self.focus = None;
        }
        self.relayer(width, height)
    }

    pub fn set_focus(&mut self, focus: Option<String>) {
        self.focus = focus;
    }

    /// The layer choices for the tiles as shown now, if they differ from the last sent.
    pub fn relayer(&mut self, width: f32, height: f32) -> Option<Vec<(String, Layer)>> {
        let tiles = self.tile_refs();
        let mut sizes = tile_sizes(
            &tiles,
            &self.arrangement(),
            self.speaker_view(),
            width,
            height,
        );
        if !self.view {
            // Only the floating preview (the main tile, small) is on screen; the rest pauses.
            let shown = self
                .preview_shown()
                .then(|| self.preview_tile().map(|t| t.tile.id.clone()))
                .flatten();
            for (id, s) in &mut sizes {
                if shown.as_deref() == Some(id.as_str()) {
                    s.width = PREVIEW_W;
                } else {
                    s.visible = false;
                }
            }
        }
        let choices = layer_choices(&tiles, &sizes, self.focus.as_deref());
        (choices != self.sent).then(|| {
            self.sent.clone_from(&choices);
            choices
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_member_menu_is_clamped_to_the_window() {
        let win = iced::Size::new(1200.0, 720.0);
        let (w, h) = (MENU_WIDTH, 100.0);
        // Near the bottom right: pulled back so the whole card is visible.
        let (l, t) = menu_origin(iced::Point::new(1190.0, 700.0), w, h, win);
        assert!(l + w <= win.width && t + h <= win.height, "{l} {t}");
        // In the middle: exactly where the pointer is.
        assert_eq!(
            menu_origin(iced::Point::new(300.0, 200.0), w, h, win),
            (300.0, 200.0)
        );
        // Tiny window: never off the top left.
        assert_eq!(
            menu_origin(
                iced::Point::new(5.0, 5.0),
                w,
                h,
                iced::Size::new(100.0, 50.0)
            ),
            (8.0, 8.0)
        );
    }

    fn st(user: &str, conn: &str, at: u64) -> MemberState {
        MemberState {
            user: UserId::new(user),
            connection_id: conn.to_owned(),
            joined_at: at,
            ..MemberState::default()
        }
    }

    fn name(u: &UserId) -> String {
        u.0.to_uppercase()
    }

    #[test]
    fn members_in_join_order_with_speaking_by_connection() {
        let mut muted = st("b", "c2", 5);
        muted.self_mute = true;
        let states = vec![muted, st("a", "c1", 9), st("z", "c0", 1)];
        let m = room_members(
            &states,
            &["c1".into(), "c2".into()],
            &name,
            &RoomExtras::default(),
        );
        let order: Vec<_> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(order, ["Z", "B", "A"]);
        // The host says c2 speaks, but they are muted: no ring.
        assert_eq!(
            m.iter().map(|m| m.speaking).collect::<Vec<_>>(),
            [false, false, true]
        );
        assert!(m[1].muted && !m[1].deafened);
    }

    #[test]
    fn deafened_counts_as_muted_for_the_ring_and_server_flags_are_kept() {
        let mut d = st("a", "c1", 1);
        d.server_mute = true;
        let mut e = st("b", "c2", 2);
        e.self_deaf = true;
        let m = room_members(
            &[d, e],
            &["c1".into(), "c2".into()],
            &name,
            &RoomExtras::default(),
        );
        assert!(m[0].server_muted && m[0].muted && !m[0].speaking);
        assert!(m[1].deafened && !m[1].speaking);
    }

    #[test]
    fn own_level_lights_the_own_ring_and_unverified_is_marked() {
        let extra = RoomExtras {
            own: Some("c1".into()),
            own_speaking: true,
            unverified: vec!["c2".into()],
        };
        let m = room_members(&[st("a", "c1", 1), st("b", "c2", 2)], &[], &name, &extra);
        assert!(m[0].speaking && m[0].is_me);
        assert!(m[1].unverified && !m[0].unverified);
    }

    #[test]
    fn call_phase_waits_for_keys() {
        use MediaConn::*;
        let p = |state, keys_ready| call_phase(MediaStatus { state, keys_ready });
        assert_eq!(p(Connected, false), CallPhase::Connecting);
        assert_eq!(p(Connected, true), CallPhase::Connected);
        assert_eq!(p(Disconnected, true), CallPhase::Reconnecting);
        assert_eq!(p(Failed, true), CallPhase::Failed);
        assert_eq!(p(Closed, true), CallPhase::Failed);
        assert_eq!(p(New, false), CallPhase::Connecting);
        assert_eq!(CallPhase::Connected.text(), "Voice connected");
    }

    #[test]
    fn layer_choice_follows_the_size_shown() {
        use TileKind::{Camera, Screen};
        let l = |kind, width, visible, focused| layer_for(kind, width, visible, focused);
        assert_eq!(l(Camera, 200.0, false, false), Layer::Off);
        assert_eq!(l(Camera, 200.0, true, false), Layer::Q);
        assert_eq!(l(Camera, 400.0, true, false), Layer::H);
        assert_eq!(l(Camera, 700.0, true, false), Layer::F);
        assert_eq!(l(Camera, 100.0, true, true), Layer::F);
        // A screen share has no `q`.
        assert_eq!(l(Screen, 200.0, true, false), Layer::H);
        assert_eq!(Layer::Q.as_str(), "q");
        assert_eq!(Layer::Off.as_str(), "off");
    }

    fn tile(id: &str, kind: TileKind, conn: &str, local: bool) -> TileRef {
        TileRef {
            id: id.into(),
            kind,
            connection_id: conn.into(),
            local,
        }
    }

    #[test]
    fn layer_choices_skip_own_tiles_and_pause_unreported() {
        let tiles = [
            tile("c1/camera", TileKind::Camera, "c1", true),
            tile("c2/camera", TileKind::Camera, "c2", false),
            tile("c3/screen", TileKind::Screen, "c3", false),
        ];
        let mut sizes = std::collections::HashMap::new();
        sizes.insert(
            "c2/camera".to_owned(),
            TileSize {
                width: 300.0,
                visible: true,
            },
        );
        let c = layer_choices(&tiles, &sizes, Some("c3/screen"));
        assert_eq!(
            c,
            [
                ("c2/camera".to_owned(), Layer::H),
                ("c3/screen".to_owned(), Layer::Off)
            ]
        );
        // Focused but never laid out: still off (not visible).
        sizes.insert(
            "c3/screen".to_owned(),
            TileSize {
                width: 900.0,
                visible: true,
            },
        );
        let c = layer_choices(&tiles, &sizes, Some("c3/screen"));
        assert_eq!(c[1].1, Layer::F);
    }

    fn round(size: f32, cols: usize) -> RoundLayout {
        RoundLayout {
            size,
            cols,
            scroll: false,
        }
    }

    #[test]
    fn one_or_two_people_are_large_pictures() {
        for (w, h) in [(1100.0, 600.0), (344.0, 560.0)] {
            assert_eq!(round_layout(1, w, h), round(128.0, 1));
            assert_eq!(round_layout(2, w, h), round(128.0, 2));
        }
    }

    #[test]
    fn pictures_get_smaller_as_more_come_in_even_rows() {
        assert_eq!(round_layout(5, 1100.0, 600.0), round(96.0, 5));
        assert_eq!(round_layout(5, 344.0, 560.0), round(96.0, 2));
        assert_eq!(round_layout(12, 1100.0, 600.0), round(80.0, 6));
        assert_eq!(round_layout(12, 344.0, 560.0), round(64.0, 3));
        assert_eq!(round_layout(40, 1100.0, 600.0), round(56.0, 10));
        let many = round_layout(40, 344.0, 560.0);
        assert_eq!((many.size, many.cols, many.scroll), (56.0, 3, true));
    }

    #[test]
    fn speaker_view_picks_focus_then_screen_then_active_speaker() {
        let tiles = [
            tile("a/camera", TileKind::Camera, "a", false),
            tile("b/camera", TileKind::Camera, "b", false),
            tile("b/screen", TileKind::Screen, "b", false),
        ];
        let arr = |active: Option<&str>, focus: Option<&str>| arrange_tiles(&tiles, active, focus);
        assert_eq!(
            arr(None, Some("a/camera")).main.as_deref(),
            Some("a/camera")
        );
        assert_eq!(arr(Some("a"), None).main.as_deref(), Some("b/screen"));
        let cams = &tiles[..2];
        assert_eq!(
            arrange_tiles(cams, Some("b"), None).main.as_deref(),
            Some("b/camera")
        );
        assert_eq!(
            arrange_tiles(cams, None, None).main.as_deref(),
            Some("a/camera")
        );
        assert_eq!(arrange_tiles(cams, None, None).others, ["b/camera"]);
        assert_eq!(arrange_tiles(&[], None, None).main, None);
    }

    #[test]
    fn grid_is_as_square_as_the_window() {
        assert_eq!(grid_dims(0, 1.6), (1, 1));
        assert_eq!(grid_dims(1, 1.6), (1, 1));
        assert_eq!(grid_dims(2, 1.6), (2, 1));
        assert_eq!(grid_dims(4, 1.6), (2, 2));
        assert_eq!(grid_dims(5, 1.6), (3, 2));
        assert_eq!(grid_dims(9, 1.6), (3, 3));
        // A tall window stacks two.
        assert_eq!(grid_dims(2, 0.6), (1, 2));
    }

    fn subject() -> VoiceSubject {
        VoiceSubject {
            in_room: Some("r1".into()),
            is_me: false,
            mute: true,
            deafen: true,
            move_members: true,
            server_muted: false,
            server_deaf: true,
            others: vec![
                ("r1".into(), "Lounge".into()),
                ("r2".into(), "Games".into()),
            ],
        }
    }

    #[test]
    fn moderator_items_follow_permissions() {
        let items = voice_items(&subject());
        assert_eq!(
            items,
            [
                VoiceItem::Mute,
                VoiceItem::Deafen,
                VoiceItem::Move {
                    to: "r2".into(),
                    name: "Games".into()
                },
                VoiceItem::Disconnect
            ]
        );
        let s = subject();
        assert_eq!(voice_item_label(&items[0], &s), "Server mute");
        assert_eq!(voice_item_label(&items[1], &s), "Remove server deafen");
        assert_eq!(voice_item_label(&items[2], &s), "Move to Games");
        assert_eq!(voice_item_label(&items[3], &s), "Disconnect from voice");
        let me = VoiceSubject {
            is_me: true,
            ..subject()
        };
        assert!(voice_items(&me).is_empty());
        let out = VoiceSubject {
            in_room: None,
            ..subject()
        };
        assert!(voice_items(&out).is_empty());
        let only_mute = VoiceSubject {
            deafen: false,
            move_members: false,
            ..subject()
        };
        assert_eq!(voice_items(&only_mute), [VoiceItem::Mute]);
    }

    #[test]
    fn mismatch_counter_marks_after_repeats_and_clears_on_a_good_frame() {
        let mut c = MismatchCounter::new(3);
        assert!(!c.mismatch("c2", "camera"));
        assert!(!c.mismatch("c2", "camera"));
        assert!(c.mismatch("c2", "camera"));
        assert_eq!(c.bad(), ["c2"]);
        assert!(c.ok("c2", "camera"));
        assert!(c.bad().is_empty());
        assert!(!c.ok("c2", "camera"));
    }

    #[test]
    fn good_audio_does_not_clear_a_run_of_bad_video() {
        let mut c = MismatchCounter::new(3);
        for _ in 0..3 {
            c.mismatch("c2", "camera");
            // The sender's own audio arrives between the swapped video frames.
            assert!(!c.ok("c2", "audio"));
        }
        assert_eq!(c.bad(), ["c2"]);
        assert!(c.ok("c2", "camera"));
        assert!(c.bad().is_empty());
    }

    #[test]
    fn speaking_meter_holds_a_moment() {
        let mut m = SpeakingMeter::new(0.02, 300);
        assert!(!m.push(0.0, 0));
        assert!(m.push(0.1, 100));
        assert!(m.push(0.0, 350));
        assert!(!m.push(0.0, 500));
    }

    #[test]
    fn a_camera_or_share_that_is_starting_shows_it_and_waits() {
        let mut s = VoiceSnapshot::default();
        let p = panel(&s);
        assert!(!p.camera_starting && !p.screen_starting);
        s.camera_starting = true;
        s.screen_starting = true;
        let p = panel(&s);
        assert!(p.camera_starting && p.screen_starting);
        assert_eq!(p.camera, "Starting camera...");
        assert_eq!(p.screen, "Starting share...");
    }

    #[test]
    fn call_panel_says_what_each_button_does() {
        let mut s = VoiceSnapshot {
            channel: Some(ChannelId::new("r1")),
            channel_name: "Lounge".into(),
            phase: CallPhase::Connected,
            ..VoiceSnapshot::default()
        };
        let p = panel(&s);
        assert_eq!(p.title, "Lounge");
        assert_eq!(p.status, "Voice connected");
        assert_eq!(
            [
                p.mute.as_str(),
                p.deafen.as_str(),
                p.camera.as_str(),
                p.screen.as_str()
            ],
            ["Mute", "Deafen", "Turn camera on", "Share your screen"]
        );
        s.self_mute = true;
        s.self_deaf = true;
        s.camera = true;
        s.screen = true;
        let p = panel(&s);
        assert_eq!(
            [
                p.mute.as_str(),
                p.deafen.as_str(),
                p.camera.as_str(),
                p.screen.as_str()
            ],
            ["Unmute", "Undeafen", "Turn camera off", "Stop sharing"]
        );
        // Deafening mutes too: the mute button shows it.
        assert!(p.mute_on && p.deafen_on);
    }

    #[test]
    fn device_choices_round_trip_and_survive_junk() {
        let d = ChosenDevices {
            mic: "m".into(),
            camera: String::new(),
            speaker: "s".into(),
        };
        assert_eq!(ChosenDevices::parse(&d.to_json()), d);
        assert_eq!(ChosenDevices::parse("not json"), ChosenDevices::default());
        assert_eq!(
            ChosenDevices::parse(r#"{"mic":3}"#),
            ChosenDevices::default()
        );
        assert_eq!(d.pick(&d.mic), Some("m"));
        assert_eq!(d.pick(""), None);
    }

    fn vt(conn: &str, kind: TileKind, local: bool) -> VideoTile {
        VideoTile {
            tile: tile(
                &format!(
                    "{conn}/{}",
                    if kind == TileKind::Camera {
                        "camera"
                    } else {
                        "screen"
                    }
                ),
                kind,
                conn,
                local,
            ),
            name: conn.to_uppercase(),
            picture: None,
        }
    }

    fn snap_with(tiles: Vec<VideoTile>) -> VoiceSnapshot {
        VoiceSnapshot {
            channel: Some(ChannelId::new("r1")),
            tiles,
            ..VoiceSnapshot::default()
        }
    }

    #[test]
    fn tile_sizes_follow_the_arrangement() {
        let tiles = [
            tile("a/camera", TileKind::Camera, "a", false),
            tile("b/camera", TileKind::Camera, "b", false),
        ];
        // Grid, no focus and no screen share: two columns in 1000 px.
        let sizes = tile_sizes(&tiles, &Arrangement::default(), false, 1000.0, 600.0);
        assert_eq!(sizes["a/camera"].width, 500.0 - GRID_GAP);
        assert!(sizes["a/camera"].visible);
        // Speaker view: the main tile is as wide as the area, thumbnails are THUMB_W.
        let arr = arrange_tiles(&tiles, Some("b"), None);
        let sizes = tile_sizes(&tiles, &arr, true, 1000.0, 600.0);
        assert_eq!(sizes["b/camera"].width, 1000.0);
        assert_eq!(sizes["a/camera"].width, THUMB_W);
    }

    #[test]
    fn ui_sends_layers_only_when_they_change() {
        let mut ui = VoiceUi {
            view: true,
            ..VoiceUi::default()
        };
        let snap = snap_with(vec![
            vt("me", TileKind::Camera, true),
            vt("b", TileKind::Camera, false),
        ]);
        let first = ui.apply(snap.clone(), 1000.0, 600.0).expect("first choice");
        assert_eq!(first, [("b/camera".to_owned(), Layer::H)]);
        // The same call again: nothing to send.
        assert_eq!(ui.apply(snap.clone(), 1000.0, 600.0), None);
        // Focus the tile: it gets the full layer.
        ui.set_focus(Some("b/camera".into()));
        let again = ui.relayer(1000.0, 600.0).expect("changed");
        assert_eq!(again, [("b/camera".to_owned(), Layer::F)]);
        // The call view is closed: the floating preview still shows the focused tile, so its layer stays.
        ui.view = false;
        assert_eq!(ui.relayer(1000.0, 600.0), None);
        // Focus on a tile that is gone is dropped.
        ui.view = true;
        ui.apply(snap_with(vec![]), 1000.0, 600.0);
        assert_eq!(ui.focus, None);
    }

    fn member(conn: &str, name: &str) -> RoomMember {
        RoomMember {
            user: UserId::new(conn),
            connection_id: conn.to_owned(),
            name: name.to_owned(),
            speaking: false,
            muted: false,
            deafened: false,
            server_muted: false,
            server_deaf: false,
            camera: false,
            screen: false,
            unverified: false,
            is_me: false,
        }
    }

    #[test]
    fn people_without_a_camera_picture_get_an_avatar_tile() {
        let tiles = [
            vt("a", TileKind::Camera, false),
            vt("b", TileKind::Screen, false),
        ];
        let members = [member("a", "Ann"), member("b", "Bo"), member("c", "Cy")];
        let names: Vec<_> = avatar_members(&tiles, &members)
            .iter()
            .map(|m| m.name.as_str())
            .collect();
        // Ann has a camera tile; a screen share alone is not a face.
        assert_eq!(names, ["Bo", "Cy"]);
    }

    #[test]
    fn the_preview_shows_in_a_call_with_pictures_when_the_view_is_closed() {
        let mut ui = VoiceUi::default();
        assert!(!ui.preview_shown(), "no call");
        ui.apply(
            snap_with(vec![vt("b", TileKind::Camera, false)]),
            1000.0,
            600.0,
        );
        assert!(ui.preview_shown());
        ui.view = true;
        assert!(!ui.preview_shown(), "the view itself is open");
        ui.view = false;
        ui.apply(snap_with(vec![]), 1000.0, 600.0);
        assert!(!ui.preview_shown(), "no pictures");
    }

    #[test]
    fn the_preview_shows_the_main_tile_and_asks_only_for_it() {
        let mut ui = VoiceUi::default();
        let snap = snap_with(vec![
            vt("a", TileKind::Camera, false),
            vt("b", TileKind::Screen, false),
        ]);
        let layers = ui.apply(snap, 1000.0, 600.0).expect("choice");
        assert_eq!(
            ui.preview_tile().map(|t| t.tile.id.as_str()),
            Some("b/screen")
        );
        let on = |id: &str| layers.iter().find(|(i, _)| i == id).map(|(_, l)| *l);
        assert_eq!(on("a/camera"), Some(Layer::Off));
        assert_ne!(on("b/screen"), Some(Layer::Off));
    }

    #[test]
    fn a_dragged_preview_stays_inside_the_window_and_a_click_is_not_a_drag() {
        let win = iced::Size::new(800.0, 600.0);
        assert_eq!(
            clamp_preview(iced::Point::new(-5.0, 700.0), win),
            iced::Point::new(0.0, 600.0 - PREVIEW_H)
        );
        assert_eq!(
            clamp_preview(iced::Point::new(900.0, 10.0), win),
            iced::Point::new(800.0 - PREVIEW_W, 10.0)
        );
        let mut ui = VoiceUi::default();
        ui.preview_press(
            iced::Point::new(700.0, 100.0),
            iced::Point::new(600.0, 80.0),
        );
        ui.preview_move(iced::Point::new(702.0, 101.0), win);
        assert_eq!(ui.preview_release(), PreviewEnd::Click);
        assert_eq!(ui.preview_at, None);
        ui.preview_press(
            iced::Point::new(700.0, 100.0),
            iced::Point::new(600.0, 80.0),
        );
        ui.preview_move(iced::Point::new(500.0, 200.0), win);
        assert_eq!(ui.preview_release(), PreviewEnd::Moved);
        assert_eq!(ui.preview_at, Some(iced::Point::new(400.0, 180.0)));
    }

    #[test]
    fn leaving_forgets_the_call_view() {
        let mut ui = VoiceUi {
            view: true,
            ..VoiceUi::default()
        };
        ui.apply(VoiceSnapshot::default(), 800.0, 600.0);
        assert!(!ui.view);
    }

    #[test]
    fn join_retries_while_the_group_is_pending() {
        assert!(group_pending("voice join failed: GroupPending"));
        assert!(group_pending("GROUP_PENDING"));
        assert!(!group_pending("permission denied"));
        assert_eq!(RETRY_JOIN.len(), 10);
    }

    #[test]
    fn a_dragged_preview_stays_in_the_window_when_it_shrinks() {
        let ui = VoiceUi {
            preview_at: Some(iced::Point::new(1500.0, 900.0)),
            ..VoiceUi::default()
        };
        let o = ui.preview_origin(iced::Size::new(800.0, 600.0));
        assert_eq!(
            o,
            clamp_preview(
                iced::Point::new(1500.0, 900.0),
                iced::Size::new(800.0, 600.0)
            )
        );
    }
}
