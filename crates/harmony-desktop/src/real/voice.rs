// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The real backend's voice: the media engine (harmony-media) over the chat client's voice
//! calls. The UI reads a [`VoiceSnapshot`] built from the client's room states and what the
//! engine reported (connection, decoded pictures, the own microphone level).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use harmony_client::chat::{JoinOptions, LayerChoice, ModerationPatch, PeerMedia, VoiceCallState};
use harmony_media::{EngineConfig, EngineEvent, MediaEngine, MediaError, ScreenOptions};

use super::live::Live;
use crate::backend::{BackendError, ChannelId, Result, UserId};
use crate::calls::{CallEvent, CallInfo};
use crate::voice::{
    CallPhase, ChosenDevices, DeviceInfo, DeviceLists, Layer, MediaConn, MediaStatus, MemberState,
    MismatchCounter, Picture, RoomExtras, SpeakingMeter, TileKind, TileRef, VideoTile,
    VoiceSnapshot, call_phase, room_members,
};

/// The call event of a client library voice event, if it is one. `calls` reads the live calls
/// (what `voice.ready` listed).
pub fn call_event(
    e: &harmony_client::chat::VoiceEvent,
    calls: impl FnOnce() -> Vec<serde_json::Value>,
) -> Option<CallEvent> {
    use harmony_client::chat::VoiceEvent as V;
    Some(match e {
        V::Ready => CallEvent::Ready(calls().iter().filter_map(call_info).collect()),
        V::CallRing { call, muted } => CallEvent::Ring {
            call: call_info(call)?,
            muted: *muted,
        },
        V::CallRingStop {
            channel_id,
            call_id,
            reason,
        } => CallEvent::RingStop {
            channel: ChannelId::new(channel_id),
            call_id: call_id.clone(),
            reason: reason.clone(),
        },
        V::Call { name, call } => CallEvent::Changed {
            name: name.clone(),
            call: call_info(call)?,
        },
        V::CallMissed {
            channel_id,
            call_id,
            from,
        } => CallEvent::Missed {
            channel: ChannelId::new(channel_id),
            call_id: call_id.clone(),
            from: UserId::new(from),
        },
        _ => return None,
    })
}

/// A call as the server sends it (`Call` in the voice spec §3.1).
pub fn call_info(v: &serde_json::Value) -> Option<CallInfo> {
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
    let users = |k: &str| -> Vec<UserId> {
        v.get(k)
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|u| u.as_str())
                    .map(UserId::new)
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(CallInfo {
        id: text("id")?,
        channel: ChannelId::new(text("channel_id")?),
        started_by: UserId::new(text("started_by")?),
        started_at: v.get("started_at").and_then(serde_json::Value::as_i64)?,
        ended_at: v.get("ended_at").and_then(serde_json::Value::as_i64),
        ringing: users("ringing"),
        participants: users("participants"),
        joined: users("joined"),
        declined: users("declined"),
        missed: users("missed"),
        muted: v.get("muted").and_then(serde_json::Value::as_bool),
    })
}

/// Makes the engine's config for a join: the system's devices (or fakes in tests).
pub type ConfigMaker =
    Arc<dyn Fn(&ChosenDevices) -> std::result::Result<EngineConfig, MediaError> + Send + Sync>;

fn system_config(c: &ChosenDevices) -> std::result::Result<EngineConfig, MediaError> {
    let mut cfg = EngineConfig::system()?;
    cfg.input_device = c.pick(&c.mic).map(str::to_owned);
    cfg.output_device = c.pick(&c.speaker).map(str::to_owned);
    Ok(cfg)
}

struct Vs {
    engine: Option<MediaEngine>,
    /// Counts the engines this call state has had (also one cleared): a camera or share that
    /// finishes on an older one must not set the flags of the current call.
    epoch: u64,
    /// The newest join under way (its number, its room): core has no call state before the
    /// first join is installed, so Leave takes the room to cancel from here.
    joining: Option<(u64, String)>,
    channel: Option<String>,
    status: MediaStatus,
    chosen: ChosenDevices,
    self_mute: bool,
    self_deaf: bool,
    camera: bool,
    screen: bool,
    /// Own tracks being sent; a `Preview` queued before a stop is dropped.
    sending: Sending,
    note: Option<String>,
    pics: HashMap<String, (TileRef, Picture)>,
    /// Since when a remote tile's track has been missing from the host's list.
    gone_since: HashMap<String, Instant>,
    meter: SpeakingMeter,
    own_speaking: bool,
    started: Instant,
    /// The newest frame of each tile, waiting to be converted and drawn.
    feed: TileFeed,
    volumes: HashMap<String, (f32, bool)>,
    /// Failed sender checks in a row per connection (three: "not verified").
    mismatch: MismatchCounter,
}

impl Vs {
    fn new(chosen: ChosenDevices) -> Self {
        Self {
            engine: None,
            epoch: 0,
            joining: None,
            channel: None,
            status: MediaStatus::default(),
            chosen,
            self_mute: false,
            self_deaf: false,
            camera: false,
            screen: false,
            sending: Sending::default(),
            note: None,
            pics: HashMap::new(),
            gone_since: HashMap::new(),
            meter: SpeakingMeter::new(0.02, 300),
            own_speaking: false,
            started: Instant::now(),
            feed: TileFeed::default(),
            volumes: HashMap::new(),
            mismatch: MismatchCounter::new(3),
        }
    }

    /// The call ends here: forget everything of it and hand back the engine, which the caller
    /// closes (after releasing the lock: closing joins threads, and its last event comes here).
    fn end_call(&mut self) -> Option<MediaEngine> {
        self.epoch += 1;
        self.joining = None;
        self.channel = None;
        self.status = MediaStatus::default();
        self.pics.clear();
        self.gone_since.clear();
        self.sending = Sending::default();
        self.feed = TileFeed::default();
        self.camera = false;
        self.screen = false;
        self.mismatch = MismatchCounter::new(3);
        self.engine.take()
    }

    /// The engine reported `Closed`: if it is the one kept here, it is closed for good (core
    /// closes it before it joins again, or gives up): drop it, with what it was sending.
    fn drop_closed_engine(&mut self) -> bool {
        let closed = self
            .engine
            .as_ref()
            .is_some_and(|e| e.state() == harmony_client::chat::MediaState::Closed);
        if closed {
            self.epoch += 1;
            self.engine = None;
            self.sending = Sending::default();
            self.camera = false;
            self.screen = false;
            self.pics.retain(|_, (t, _)| !t.local);
        }
        closed
    }

    /// A camera or share start or stop finished: records it unless the call's engine changed
    /// meanwhile (then the flags belong to another call). True if it was recorded.
    fn finish_capture(&mut self, epoch: u64, track: &str, on: bool, ok: bool) -> bool {
        if self.epoch != epoch {
            return false;
        }
        let kind = if track == "screen" {
            TileKind::Screen
        } else {
            TileKind::Camera
        };
        if !on {
            self.pics.retain(|_, (t, _)| !(t.local && t.kind == kind));
        }
        self.sending.set(track, on && ok);
        if track == "screen" {
            self.screen = on && ok;
        } else {
            self.camera = on && ok;
        }
        true
    }

    /// Makes the engine as muted and deafened as the UI shows (the one place that applies it).
    fn sync_engine(&self) {
        if let Some(e) = &self.engine {
            e.set_muted(self.self_mute || self.self_deaf);
            e.set_deafened(self.self_deaf);
        }
    }

    /// There is no microphone: the member is muted. True if the room must be told.
    fn mute_for_no_mic(&mut self) -> bool {
        let tell = !self.self_mute;
        self.self_mute = true;
        self.sync_engine();
        tell
    }

    /// After core's automatic rejoin the host knows the join's original mute state: what to
    /// announce again (mute, deaf) so the room shows what the UI shows.
    fn rejoin_announcement(&self, host_mute: bool, host_deaf: bool) -> Option<(bool, bool)> {
        let want = (self.self_mute || self.self_deaf, self.self_deaf);
        (want != (host_mute, host_deaf)).then_some(want)
    }
}

/// How long Leave waits for the host before it ends the call locally anyway.
const LEAVE_WAIT: Duration = Duration::from_secs(5);
/// How long sign-out waits for the host: the login screen must not hang on a dead server.
const SIGN_OUT_WAIT: Duration = Duration::from_secs(3);
/// How long an ended session waits for the host (it has revoked the session already).
const SESSION_END_WAIT: Duration = Duration::from_secs(2);
/// How long closing the engine may take (it joins its device threads) before we go on.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// The error of a join that a leave ended (core's wording).
const LEFT_WHILE_JOINING: &str = "left while joining";

/// What leaving a call needs from the chat client (a fake in the tests).
trait CallHost: Send + Sync {
    /// The room of the call this device is in, also while it reconnects.
    fn call_channel(&self) -> Option<String>;
    fn leave<'a>(
        &'a self,
        channel: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::result::Result<(), String>> + Send + 'a>,
    >;
}

impl CallHost for super::Client {
    fn call_channel(&self) -> Option<String> {
        self.voice_call().map(|c| c.channel_id)
    }
    fn leave<'a>(
        &'a self,
        channel: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::result::Result<(), String>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.voice_leave(channel)
                .await
                .map_err(|e| format!("{e:?}"))
        })
    }
}

/// Closes the engine off the async threads (it joins its capture and encoder threads).
async fn close_engine(engine: Option<MediaEngine>) {
    let Some(engine) = engine else { return };
    let task = tokio::task::spawn_blocking(move || PeerMedia::close(&engine));
    let _ = tokio::time::timeout(CLOSE_WAIT, task).await;
}

/// Ends the call: leaves it on the host (cancelling a rejoin too; for at most `wait`), then
/// always closes the engine and clears the call's state, so the microphone, camera and screen
/// are released whatever the host did. Returns what leaving on the host gave.
async fn end_call_with(
    host: &dyn CallHost,
    s: &Mutex<Vs>,
    wait: Duration,
) -> std::result::Result<(), String> {
    // The call's room, and the room of a join still under way (core cancels it and gives the
    // connection back). Taking the join marks it as left for its own check afterwards.
    let joining = s
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .joining
        .take()
        .map(|(_, c)| c);
    let mut rooms: Vec<String> = host.call_channel().into_iter().collect();
    rooms.extend(joining.filter(|j| !rooms.contains(j)));
    let mut left = Ok(());
    for ch in rooms {
        let r = match tokio::time::timeout(wait, host.leave(&ch)).await {
            Ok(r) => r,
            Err(_) => Err("the host did not answer".to_owned()),
        };
        left = left.and(r);
    }
    let engine = s.lock().unwrap_or_else(PoisonError::into_inner).end_call();
    close_engine(engine).await;
    left
}

/// A join attempt of `mine` for `channel` ended with `tried`. A join that succeeded after a
/// Leave (or after a join of another room) is left again; one that a newer join of the same
/// room replaced is that join's business. Returns whether the call is kept.
async fn settle_join(
    host: &dyn CallHost,
    s: &Mutex<Vs>,
    mine: u64,
    channel: &str,
    tried: std::result::Result<(), String>,
    wait: Duration,
) -> std::result::Result<bool, String> {
    let (own, replaced_by_same_room) = {
        let mut v = s.lock().unwrap_or_else(PoisonError::into_inner);
        match &v.joining {
            Some((n, _)) if *n == mine => {
                v.joining = None;
                (true, false)
            }
            Some((_, c)) => (false, c == channel),
            None => (false, false),
        }
    };
    match tried {
        Ok(()) if own || replaced_by_same_room => Ok(true),
        Ok(()) => {
            let _ = tokio::time::timeout(wait, host.leave(channel)).await;
            Ok(false)
        }
        Err(e) if e.contains(LEFT_WHILE_JOINING) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Ends the call of a session that ended.
#[derive(Clone)]
pub struct SessionEnder {
    s: Arc<Mutex<Vs>>,
    seq: Arc<AtomicU64>,
}

impl SessionEnder {
    /// Leaves with a short wait (the host has revoked the session already), closes the engine,
    /// then lets core close what is left of the call. Runs on its own, not on the UI.
    pub async fn run(&self, live: Option<Arc<Live>>) {
        let Some(live) = live else { return };
        self.seq.fetch_add(1, Ordering::SeqCst);
        let _ = end_call_with(&live.client, &self.s, SESSION_END_WAIT).await;
        live.client.close();
        live.notify_voice();
    }
}

/// Joins again while the room's group is still pending, unless a leave (or a newer join) bumped
/// `seq` meanwhile.
async fn join_retries<F, Fut>(
    seq: &AtomicU64,
    mine: u64,
    pauses: &[u64],
    mut attempt: F,
) -> std::result::Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<(), String>>,
{
    let mut last = Ok(());
    for pause in std::iter::once(&0).chain(pauses.iter()) {
        tokio::time::sleep(Duration::from_millis(*pause)).await;
        if seq.load(Ordering::SeqCst) != mine {
            return Err(LEFT_WHILE_JOINING.to_owned());
        }
        last = attempt().await;
        match &last {
            Err(e) if crate::voice::group_pending(e) => {}
            _ => break,
        }
    }
    last
}

/// The room and phase the call has on screen: the call stays (as reconnecting) while core joins
/// again after a lost connection or a move, and follows a move to the new room.
pub fn call_view(
    call: Option<&VoiceCallState>,
    status: MediaStatus,
) -> (Option<String>, CallPhase) {
    match call {
        None => (None, call_phase(status)),
        Some(c) if c.reconnecting => (Some(c.channel_id.clone()), CallPhase::Reconnecting),
        Some(c) => (Some(c.channel_id.clone()), call_phase(status)),
    }
}

/// Why a camera or share cannot start now (`None`: it can).
fn capture_blocked(call: Option<&VoiceCallState>, has_engine: bool) -> Option<&'static str> {
    match call {
        None => Some("Join a voice channel first."),
        Some(c) if c.reconnecting || !has_engine => {
            Some("The call is reconnecting. Try again when it is back.")
        }
        Some(_) => None,
    }
}

/// Which of the own tracks are being sent; a `Preview` of one that is not is stale.
#[derive(Default)]
struct Sending {
    camera: bool,
    screen: bool,
}

impl Sending {
    fn accepts(&self, track: &str) -> bool {
        if track == "screen" {
            self.screen
        } else {
            self.camera
        }
    }
    fn set(&mut self, track: &str, on: bool) {
        if track == "screen" {
            self.screen = on;
        } else {
            self.camera = on;
        }
    }
}

pub struct VoiceHost {
    ringer: crate::ringer::Ringer,
    s: Arc<Mutex<Vs>>,
    maker: Mutex<ConfigMaker>,
    /// Bumped by every join and leave: a join that is not the newest stops retrying.
    join_seq: Arc<AtomicU64>,
}

fn media(e: &MediaError) -> BackendError {
    BackendError(format!("Voice: {e}"))
}

impl Default for VoiceHost {
    fn default() -> Self {
        Self {
            ringer: crate::ringer::Ringer::new(Arc::new(harmony_media::cpal_audio::CpalAudio)),
            s: Arc::new(Mutex::new(Vs::new(
                super::super::prefs::load_voice_devices(),
            ))),
            maker: Mutex::new(Arc::new(system_config)),
            join_seq: Arc::new(AtomicU64::new(0)),
        }
    }
}

/// I420 to RGBA (BT.601, limited range).
fn rgba(f: &harmony_media::VideoFrame) -> Vec<u8> {
    let (w, h) = (f.width as usize, f.height as usize);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let yy = f64::from(f.y[y * w + x]) - 16.0;
            let (u, v) = (
                f64::from(f.u[(y / 2) * (w / 2) + x / 2]) - 128.0,
                f64::from(f.v[(y / 2) * (w / 2) + x / 2]) - 128.0,
            );
            let c = |n: f64| n.clamp(0.0, 255.0) as u8;
            out.extend_from_slice(&[
                c(1.164 * yy + 1.596 * v),
                c(1.164 * yy - 0.392 * u - 0.813 * v),
                c(1.164 * yy + 2.017 * u),
                255,
            ]);
        }
    }
    out
}

impl VoiceHost {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vs> {
        self.s.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn set_config(&self, m: ConfigMaker) {
        *self.maker.lock().unwrap_or_else(PoisonError::into_inner) = m;
    }

    pub async fn join(&self, live: &Arc<Live>, channel: &ChannelId) -> Result<()> {
        let client = live.client.clone();
        let mine = self.join_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.lock().joining = Some((mine, channel.0.clone()));
        if let Some(ch) = client.call_channel() {
            let _ = client.voice_leave(&ch).await;
        }
        let (chosen, mute, deaf) = {
            let v = self.lock();
            (v.chosen.clone(), v.self_mute, v.self_deaf)
        };
        let maker = self
            .maker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let config = maker(&chosen).map_err(|e| media(&e))?;
        let (s_engine, s_event, l) = (self.s.clone(), self.s.clone(), Arc::downgrade(live));
        let c_engine = client.clone();
        let factory = harmony_media::glue::factory(
            client.clone(),
            config,
            Arc::new(move |j, e| {
                let mut v = s_engine.lock().unwrap_or_else(PoisonError::into_inner);
                v.status = MediaStatus::default();
                v.pics.clear();
                v.sending = Sending::default();
                v.feed = TileFeed::default();
                v.camera = false;
                v.screen = false;
                v.mismatch = MismatchCounter::new(3);
                // The volumes chosen for screen shares apply to the new engine too.
                for (conn, (volume, muted)) in &v.volumes {
                    e.set_screen_volume(conn, if *muted { 0.0 } else { *volume });
                }
                v.epoch += 1;
                v.engine = Some(e);
                v.sync_engine();
                // Core's rejoin (a move, a lost connection) joins with the original options:
                // a member who muted since, or has no microphone, is announced again.
                if let Some((m, d)) = v.rejoin_announcement(j.state.self_mute, j.state.self_deaf) {
                    let (client, channel) = (c_engine.clone(), j.state.channel_id.clone());
                    drop(v);
                    if let Ok(rt) = tokio::runtime::Handle::try_current() {
                        drop(rt.spawn(async move {
                            let _ = client.voice_set_self(&channel, Some(m), Some(d)).await;
                        }));
                    }
                }
            }),
            // Weak: core keeps this closure with the call, and the `Live` holds the client.
            Arc::new(move |ev| {
                if let Some(l) = l.upgrade() {
                    on_event(&s_event, &l, ev);
                }
            }),
        );
        let opts = JoinOptions {
            self_mute: mute || deaf,
            self_deaf: deaf,
            // Joining a DM starts or answers its call: the others are rung when it starts.
            ring: true,
        };
        // A new room's MLS group may still be on its way (`GroupPending`): try again a few times.
        let tried = join_retries(&self.join_seq, mine, &crate::voice::RETRY_JOIN, || async {
            client
                .voice_join(&channel.0, opts.clone(), factory.clone())
                .await
                .map(|_| ())
                .map_err(|e| format!("{e:?}"))
        })
        .await;
        // A join that a leave or a newer join overtook is not an error to show.
        match settle_join(&client, &self.s, mine, &channel.0, tried, LEAVE_WAIT).await {
            Ok(true) => {}
            Ok(false) => {
                live.notify_voice();
                return Ok(());
            }
            Err(e) => return Err(BackendError(e)),
        }
        self.lock().channel = Some(channel.0.clone());
        live.notify_voice();
        Ok(())
    }

    pub async fn decline(&self, live: &Arc<Live>, channel: &ChannelId) -> Result<()> {
        live.client
            .call_decline(&channel.0)
            .await
            .map_err(|e| BackendError(format!("{e:?}")))
    }

    pub async fn records(&self, live: &Arc<Live>, channel: &ChannelId) -> Result<Vec<CallInfo>> {
        let page = live
            .client
            .calls_list(&channel.0, None, Some(50))
            .await
            .map_err(|e| BackendError(format!("{e:?}")))?;
        Ok(page.items.iter().filter_map(call_info).collect())
    }

    /// Plays the ring sound while a loud ring is on screen.
    pub fn ring_sound(&self, on: bool) {
        // The chosen speakers, like the call (the system default when none was chosen).
        let device = {
            let v = self.lock();
            v.chosen.pick(&v.chosen.speaker).map(str::to_owned)
        };
        self.ringer.set(on, device);
    }

    /// Leaves for good: cancels a join and its retries, leaves on the host (also while the call
    /// reconnects), and always closes the engine and clears the call here, whatever the host
    /// answered (or did not).
    pub async fn leave(&self, live: &Arc<Live>) -> Result<()> {
        self.join_seq.fetch_add(1, Ordering::SeqCst);
        if let Err(e) = end_call_with(&live.client, &self.s, LEAVE_WAIT).await {
            eprintln!("harmony-desktop: leaving the call on the host failed: {e}");
        }
        live.notify_voice();
        Ok(())
    }

    /// Ends the call for a sign-out: like Leave, with a shorter wait for the host.
    pub async fn end_for_sign_out(&self, live: &Arc<Live>) {
        self.join_seq.fetch_add(1, Ordering::SeqCst);
        let _ = end_call_with(&live.client, &self.s, SIGN_OUT_WAIT).await;
    }

    /// Ends the call here without asking the host (closing the app, tests).
    #[cfg(test)]
    pub fn end_locally(&self) {
        self.join_seq.fetch_add(1, Ordering::SeqCst);
        let engine = self.lock().end_call();
        if let Some(e) = engine {
            PeerMedia::close(&e);
        }
    }

    /// The engine of the call (tests).
    #[cfg(test)]
    pub fn engine(&self) -> Option<MediaEngine> {
        self.lock().engine.clone()
    }

    /// A handle that ends the call when the session ends (it outlives `&self`).
    pub fn session_ender(&self) -> SessionEnder {
        SessionEnder {
            s: self.s.clone(),
            seq: self.join_seq.clone(),
        }
    }

    pub async fn set_self(&self, live: &Arc<Live>, mute: bool, deaf: bool) -> Result<()> {
        {
            let mut v = self.lock();
            v.self_mute = mute;
            v.self_deaf = deaf;
            v.sync_engine();
        }
        // Also while the call reconnects: core's rejoin uses what is set here.
        if let Some(ch) = live.client.call_channel() {
            live.client
                .voice_set_self(&ch, Some(mute || deaf), Some(deaf))
                .await
                .map_err(|e| BackendError(format!("{e:?}")))?;
        }
        live.notify_voice();
        Ok(())
    }

    pub async fn camera(&self, live: &Arc<Live>, on: bool) -> Result<()> {
        self.capture(live, "camera", on, false).await
    }

    pub async fn screen(&self, live: &Arc<Live>, on: bool, audio: bool) -> Result<()> {
        self.capture(live, "screen", on, audio).await
    }

    /// Starts or stops the own camera or screen share.
    async fn capture(
        &self,
        live: &Arc<Live>,
        track: &'static str,
        on: bool,
        audio: bool,
    ) -> Result<()> {
        let call = live.client.voice_call();
        let (engine, device, epoch) = {
            let v = self.lock();
            (
                v.engine.clone(),
                v.chosen.pick(&v.chosen.camera).map(str::to_owned),
                v.epoch,
            )
        };
        if on && let Some(why) = capture_blocked(call.as_ref(), engine.is_some()) {
            return Err(BackendError(why.into()));
        }
        let Some(engine) = engine else {
            // Nothing is open (the call is reconnecting or over): turning it off is done.
            self.lock().finish_capture(epoch, track, false, true);
            live.notify_voice();
            return Ok(());
        };
        self.lock().sending.set(track, on);
        let result = match (on, track) {
            (true, "camera") => engine.start_camera(device).await.map_err(|e| media(&e)),
            (true, _) => engine
                .start_screen(ScreenOptions {
                    audio,
                    ..ScreenOptions::default()
                })
                .await
                .map_err(|e| media(&e)),
            (false, "camera") => {
                engine.stop_camera();
                Ok(())
            }
            (false, _) => {
                engine.stop_screen();
                Ok(())
            }
        };
        let current = {
            let mut v = self.lock();
            let current = v.finish_capture(epoch, track, on, result.is_ok());
            if current {
                v.note = result.as_ref().err().map(|e| e.0.clone());
            }
            current
        };
        live.notify_voice();
        if !current && on && result.is_ok() {
            // Started on an engine that is not the call's any more: it must not go on.
            if track == "camera" {
                engine.stop_camera();
            } else {
                engine.stop_screen();
            }
            return Err(BackendError(
                "The call changed while this was starting.".into(),
            ));
        }
        result
    }

    /// The layer to ask the host for each tile (by tile id `connection/track`).
    pub fn subscribe(&self, live: &Arc<Live>, choices: &[(String, Layer)]) {
        let Some(own) = live.client.voice_own() else {
            return;
        };
        let tracks = live.client.voice_tracks(&own.channel_id);
        let list: Vec<LayerChoice> = choices
            .iter()
            .filter_map(|(id, layer)| {
                let (conn, track) = id.split_once('/')?;
                let t = tracks
                    .iter()
                    .find(|t| t.source == conn && t.track == track)?;
                Some(LayerChoice {
                    mid: t.mid.clone(),
                    layer: layer.as_str().to_owned(),
                })
            })
            .collect();
        live.client.voice_subscribe(&own.channel_id, &list);
    }

    pub async fn moderate(
        &self,
        live: &Arc<Live>,
        channel: &ChannelId,
        user: &UserId,
        mute: Option<bool>,
        deaf: Option<bool>,
    ) -> Result<()> {
        live.client
            .voice_moderate(
                &channel.0,
                &user.0,
                &ModerationPatch {
                    server_mute: mute,
                    server_deaf: deaf,
                },
            )
            .await
            .map_err(|e| BackendError(format!("{e:?}")))?;
        Ok(())
    }

    pub async fn devices(&self) -> Result<DeviceLists> {
        let maker = self
            .maker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let cfg = maker(&ChosenDevices::default()).map_err(|e| media(&e))?;
        let d = |l: Vec<harmony_media::Device>| {
            l.into_iter()
                .map(|d| DeviceInfo {
                    id: d.id,
                    name: d.name,
                })
                .collect::<Vec<_>>()
        };
        Ok(DeviceLists {
            mics: d(cfg.audio.inputs()),
            speakers: d(cfg.audio.outputs()),
            cameras: d(cfg.camera.list().await.unwrap_or_default()),
        })
    }

    /// Remembers the choice and applies it to the running call: the engine opens the new
    /// microphone, speakers or camera first and keeps the old one when that fails.
    pub async fn set_devices(&self, live: Option<&Arc<Live>>, c: ChosenDevices) -> Result<()> {
        let (engine, old, camera_on, epoch) = {
            let mut v = self.lock();
            let old = std::mem::replace(&mut v.chosen, c.clone());
            (v.engine.clone(), old, v.camera, v.epoch)
        };
        let Some(engine) = engine else {
            return Ok(());
        };
        let pick = |s: &str| c.pick(s).map(str::to_owned);
        let mut failed = None;
        // What stays chosen: a device that did not open keeps its old choice, so choosing it
        // again tries again.
        let mut kept = c.clone();
        if old.mic != c.mic {
            if let Err(e) = engine.set_input_device(pick(&c.mic)) {
                kept.mic = old.mic.clone();
                failed = Some(e);
            }
        }
        if old.speaker != c.speaker {
            if let Err(e) = engine.set_output_device(pick(&c.speaker)) {
                kept.speaker = old.speaker.clone();
                failed = Some(e);
            }
        }
        if old.camera != c.camera && camera_on {
            if let Err(e) = engine.switch_camera(pick(&c.camera)).await {
                kept.camera = old.camera.clone();
                failed = Some(e);
            }
            // Turned off while the switch was opening the new camera: it must not come back on.
            if !self.lock().camera {
                engine.stop_camera();
            }
        }
        // The call may have ended meanwhile (the setters then fail because the engine is closed):
        // the choice stands, and there is nothing to say about a call that is gone.
        let current = {
            let mut v = self.lock();
            let current = v.epoch == epoch;
            if current {
                v.chosen = kept;
                v.note = failed.as_ref().map(|e| media(e).0);
            }
            current
        };
        if let Some(live) = live {
            live.notify_voice();
        }
        match failed {
            Some(e) if current => Err(media(&e)),
            _ => Ok(()),
        }
    }

    pub fn set_screen_volume(&self, conn: String, volume: f32, muted: bool) {
        let mut v = self.lock();
        if let Some(e) = &v.engine {
            e.set_screen_volume(&conn, if muted { 0.0 } else { volume });
        }
        v.volumes.insert(conn, (volume, muted));
    }

    pub fn snapshot(&self, live: &Arc<Live>) -> VoiceSnapshot {
        let client = &live.client;
        // The call on screen is core's call state: it stays while the call reconnects, when
        // there is no own connection (`voice_own`) for a while.
        let call = client.voice_call();
        let own = client.voice_own();
        let own_channel = call.as_ref().map(|c| c.channel_id.clone());
        let mut rooms = HashMap::new();
        let mut room_ids: Vec<String> = client
            .voice_busy_rooms()
            .into_iter()
            .map(|(_, c)| c)
            .collect();
        room_ids.extend(own_channel.clone());
        room_ids.sort();
        room_ids.dedup();
        let mut v = self.lock();
        let speaking = own_channel
            .as_deref()
            .and_then(|c| client.voice_speaking(c))
            .unwrap_or_default();
        let name_of = |u: &UserId| live.display_name(&u.0);
        for id in room_ids {
            let states: Vec<MemberState> = client
                .voice_room(&id)
                .into_iter()
                .map(|s| MemberState {
                    user: UserId::new(s.fid),
                    connection_id: s.connection_id,
                    joined_at: s.joined_at,
                    self_mute: s.self_mute,
                    self_deaf: s.self_deaf,
                    server_mute: s.server_mute,
                    server_deaf: s.server_deaf,
                    camera: s.camera,
                    screen: s.screen,
                })
                .collect();
            let mine = own_channel.as_deref() == Some(id.as_str());
            let extra = RoomExtras {
                own: own
                    .as_ref()
                    .filter(|_| mine)
                    .map(|o| o.connection_id.clone()),
                own_speaking: v.own_speaking,
                unverified: v.mismatch.bad(),
            };
            rooms.insert(
                ChannelId::new(&id),
                room_members(&states, &speaking.speaking, &name_of, &extra),
            );
        }
        // Pictures of tracks the host no longer sends us (a share stopped) go with them.
        let tracks: Vec<(String, String)> = own_channel
            .as_deref()
            .map(|c| {
                client
                    .voice_tracks(c)
                    .into_iter()
                    .map(|t| (t.source, t.track))
                    .collect()
            })
            .unwrap_or_default();
        let st = &mut *v;
        let (pics, gone) = (&mut st.pics, &mut st.gone_since);
        keep_live_tiles(pics, gone, &tracks, Instant::now());
        let mut tiles: Vec<VideoTile> = v
            .pics
            .values()
            .map(|(t, p)| VideoTile {
                tile: t.clone(),
                name: rooms
                    .values()
                    .flatten()
                    .find(|m| m.connection_id == t.connection_id)
                    .map(|m| m.name.clone())
                    .unwrap_or_default(),
                picture: Some(p.clone()),
            })
            .collect();
        tiles.sort_by(|a, b| a.tile.id.cmp(&b.tile.id));
        VoiceSnapshot {
            channel_name: own_channel
                .as_deref()
                .map(|c| live.voice_channel_name(c))
                .unwrap_or_default(),
            channel: own_channel.map(ChannelId::new),
            phase: call_view(call.as_ref(), v.status).1,
            self_mute: v.self_mute,
            self_deaf: v.self_deaf,
            camera: v.camera,
            screen: v.screen,
            rooms,
            active: speaking.active,
            tiles,
            screen_volume: v.volumes.clone(),
            note: v.note.clone(),
            rings: live.rings(),
            calls: client.voice_calls().iter().filter_map(call_info).collect(),
            ..VoiceSnapshot::default()
        }
    }
}

/// How long a remote tile outlives its track missing from the host's list: during a resync or
/// reconnect the list is briefly empty, and a still screen sends no picture to bring the tile back.
const TILE_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// Drops the remote pictures whose track (source connection, track name) has been absent from
/// `tracks`, the host's current `rtc.tracks`, for longer than [`TILE_GRACE`]; the own previews
/// stay.
fn keep_live_tiles(
    pics: &mut HashMap<String, (TileRef, Picture)>,
    gone_since: &mut HashMap<String, Instant>,
    tracks: &[(String, String)],
    now: Instant,
) {
    pics.retain(|id, (t, _)| {
        let track = match t.kind {
            TileKind::Screen => "screen",
            TileKind::Camera => "camera",
        };
        let live = t.local
            || tracks
                .iter()
                .any(|(source, name)| *source == t.connection_id && name == track);
        if live {
            gone_since.remove(id);
            return true;
        }
        let since = *gone_since.entry(id.clone()).or_insert(now);
        now.saturating_duration_since(since) < TILE_GRACE
    });
    gone_since.retain(|id, _| pics.contains_key(id));
}

/// Feeds the engine's sender check into the counter; true if the sender's "not verified" flipped.
fn note_verification(c: &mut MismatchCounter, conn: &str, track: &str, verified: bool) -> bool {
    let was = c.bad().iter().any(|b| b == conn);
    if verified {
        c.ok(conn, track);
    } else {
        c.mismatch(conn, track);
    }
    c.bad().iter().any(|b| b == conn) != was
}

/// How often a tile's picture is converted and drawn (about 15 a second).
const TILE_EVERY: Duration = Duration::from_millis(66);

/// What to do with a frame just stored in the [`TileFeed`].
#[derive(Debug, PartialEq, Eq)]
enum Offer {
    /// The tile is due: convert it now.
    Now,
    /// Not yet due: convert the newest frame after this wait (the last picture of a still
    /// screen is drawn too).
    Later(Duration),
    /// A conversion is already waiting for this tile: it takes the newest frame.
    Held,
}

/// The sequence number of the next frame taken for conversion (across engines, so a conversion
/// of a replaced engine never looks newer than one of the current engine).
static FRAME_SEQ: AtomicU64 = AtomicU64::new(1);

/// The newest decoded frame of each tile and when each tile was last drawn. Frames arrive at the
/// decoder's rate; a tile converts at most one per [`TILE_EVERY`], only the newest, and one
/// conversion at a time, so the work is bounded and no frame queue builds up.
#[derive(Default)]
struct TileFeed {
    pending: HashMap<String, (TileRef, Arc<harmony_media::VideoFrame>)>,
    drawn: HashMap<String, Instant>,
    /// Tiles with a conversion scheduled (not yet started).
    armed: HashSet<String>,
    /// Tiles with a conversion running: a frame arriving meanwhile waits for it.
    busy: HashSet<String>,
    /// The sequence number of the picture shown per tile.
    shown: HashMap<String, u64>,
}

impl TileFeed {
    fn offer(
        &mut self,
        tile: TileRef,
        frame: Arc<harmony_media::VideoFrame>,
        now: Instant,
    ) -> Offer {
        let id = tile.id.clone();
        self.pending.insert(id.clone(), (tile, frame));
        self.due(&id, now)
    }

    /// What to do about the waiting frame of `id`.
    fn due(&mut self, id: &str, now: Instant) -> Offer {
        if self.busy.contains(id) || self.armed.contains(id) {
            return Offer::Held;
        }
        let wait = self.drawn.get(id).map_or(Duration::ZERO, |t| {
            TILE_EVERY.saturating_sub(now.saturating_duration_since(*t))
        });
        self.armed.insert(id.to_owned());
        if wait.is_zero() {
            Offer::Now
        } else {
            Offer::Later(wait)
        }
    }

    /// The newest frame of tile `id`, to convert now (until [`finish`](Self::finish)).
    fn take(
        &mut self,
        id: &str,
        now: Instant,
    ) -> Option<(TileRef, Arc<harmony_media::VideoFrame>, u64)> {
        self.armed.remove(id);
        let f = self.pending.remove(id)?;
        self.busy.insert(id.to_owned());
        self.drawn.insert(id.to_owned(), now);
        Some((f.0, f.1, FRAME_SEQ.fetch_add(1, Ordering::SeqCst)))
    }

    /// The conversion of frame `seq` of `id` is over. Returns whether its picture may be shown
    /// (none newer was) and what to do about a frame that arrived meanwhile.
    fn finish(&mut self, id: &str, seq: u64, now: Instant) -> (bool, Offer) {
        self.busy.remove(id);
        let newest = self.shown.get(id).is_none_or(|s| *s < seq);
        if newest {
            self.shown.insert(id.to_owned(), seq);
        }
        let next = if self.pending.contains_key(id) {
            self.due(id, now)
        } else {
            Offer::Held
        };
        (newest, next)
    }
}

/// Runs `f` off the caller's thread (the engine's event task must not convert pictures).
fn off_thread(f: impl FnOnce() + Send + 'static) {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        drop(h.spawn_blocking(f));
    } else {
        std::thread::spawn(f);
    }
}

/// Converts the newest frame of tile `id` (outside the voice lock) and shows it; a frame that
/// arrived meanwhile is converted next.
fn deliver(s: &Arc<Mutex<Vs>>, live: &Arc<Live>, id: &str) {
    let picked = s
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .feed
        .take(id, Instant::now());
    let Some((tile, frame, seq)) = picked else {
        return;
    };
    let pic = Picture::from_rgba(frame.width, frame.height, rgba(&frame));
    let mut v = s.lock().unwrap_or_else(PoisonError::into_inner);
    let (newest, next) = v.feed.finish(id, seq, Instant::now());
    // A preview queued before the stop is dropped.
    let stale = tile.local
        && !v.sending.accepts(if tile.kind == TileKind::Screen {
            "screen"
        } else {
            "camera"
        });
    let shown = newest && !stale;
    if shown {
        v.pics.insert(tile.id.clone(), (tile, pic));
    }
    drop(v);
    if shown {
        live.notify_voice();
    }
    schedule(s, live, id.to_owned(), &next);
}

/// Schedules the conversion `offer` asks for.
fn schedule(s: &Arc<Mutex<Vs>>, live: &Arc<Live>, id: String, offer: &Offer) {
    let (s, live) = (s.clone(), live.clone());
    match offer {
        Offer::Now => off_thread(move || deliver(&s, &live, &id)),
        Offer::Later(wait) => off_thread({
            let wait = *wait;
            move || {
                std::thread::sleep(wait);
                deliver(&s, &live, &id);
            }
        }),
        Offer::Held => {}
    }
}

/// What the engine reports: the connection, pictures and the own microphone level.
fn on_event(s: &Arc<Mutex<Vs>>, live: &Arc<Live>, ev: EngineEvent) {
    let mut v = s.lock().unwrap_or_else(PoisonError::into_inner);
    let changed = match ev {
        EngineEvent::State(m) => {
            let closed = matches!(m, harmony_client::chat::MediaState::Closed);
            v.status.state = match m {
                harmony_client::chat::MediaState::New => MediaConn::New,
                harmony_client::chat::MediaState::Connecting => MediaConn::Connecting,
                harmony_client::chat::MediaState::Connected => MediaConn::Connected,
                harmony_client::chat::MediaState::Disconnected => MediaConn::Disconnected,
                harmony_client::chat::MediaState::Failed => MediaConn::Failed,
                harmony_client::chat::MediaState::Closed => MediaConn::Closed,
            };
            if closed {
                v.drop_closed_engine();
            }
            true
        }
        EngineEvent::KeysReady => {
            v.status.keys_ready = true;
            true
        }
        EngineEvent::Video {
            connection_id,
            track,
            frame,
        } => {
            let kind = if track == "screen" {
                TileKind::Screen
            } else {
                TileKind::Camera
            };
            let id = format!("{connection_id}/{track}");
            let tile = TileRef {
                id: id.clone(),
                kind,
                connection_id,
                local: false,
            };
            let offer = v.feed.offer(tile, frame, Instant::now());
            drop(v);
            schedule(s, live, id, &offer);
            return;
        }
        EngineEvent::Preview { track, frame } => {
            // The own camera or screen as it is sent: a local tile of the own connection.
            if !v.sending.accepts(&track) {
                return;
            }
            let Some(own) = live.client.voice_own() else {
                return;
            };
            let kind = if track == "screen" {
                TileKind::Screen
            } else {
                TileKind::Camera
            };
            let id = format!("{}/{track}", own.connection_id);
            let tile = TileRef {
                id: id.clone(),
                kind,
                connection_id: own.connection_id,
                local: true,
            };
            let offer = v.feed.offer(tile, frame, Instant::now());
            drop(v);
            schedule(s, live, id, &offer);
            return;
        }
        EngineEvent::Level {
            connection_id: None,
            level,
        } => {
            let now = v.started.elapsed().as_millis() as u64;
            let on = v.meter.push(level, now);
            let flipped = on != v.own_speaking;
            v.own_speaking = on;
            flipped
        }
        EngineEvent::NoAudioDevice { mic, speakers } => {
            v.note = Some(
                match (mic, speakers) {
                    (true, true) => {
                        "No microphone or speakers found: you are in the call without sound."
                    }
                    (true, false) => {
                        "No microphone found: you are in the call muted and can only listen."
                    }
                    _ => "No speakers found: you are in the call but cannot hear anyone.",
                }
                .to_owned(),
            );
            let tell = mic && v.mute_for_no_mic();
            let deaf = v.self_deaf;
            if let (true, Some(own)) = (tell, live.client.voice_own()) {
                // The room shows the member as muted.
                let client = live.client.clone();
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    drop(rt.spawn(async move {
                        let _ = client
                            .voice_set_self(&own.channel_id, Some(true), Some(deaf))
                            .await;
                    }));
                }
            }
            true
        }
        EngineEvent::CaptureEnded { track, reason } => {
            // The camera or share ended by itself: stop it for good and say why.
            if track == "camera" {
                v.camera = false;
                v.sending.set("camera", false);
                v.pics
                    .retain(|_, (t, _)| !(t.local && t.kind == TileKind::Camera));
                if let Some(e) = &v.engine {
                    e.stop_camera();
                }
            } else {
                v.screen = false;
                v.sending.set("screen", false);
                v.pics
                    .retain(|_, (t, _)| !(t.local && t.kind == TileKind::Screen));
                if let Some(e) = &v.engine {
                    e.stop_screen();
                }
            }
            v.note = Some(reason);
            true
        }
        EngineEvent::ScreenAudioUnavailable { reason } => {
            v.note = Some(format!("Sharing without sound: {reason}"));
            true
        }
        EngineEvent::Verification {
            connection_id,
            track,
            verified,
        } => note_verification(&mut v.mismatch, &connection_id, &track, verified),
        _ => false,
    };
    drop(v);
    if changed {
        live.notify_voice();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_after_stop_is_dropped() {
        let mut s = Sending::default();
        assert!(!s.accepts("camera"), "nothing is sent yet");
        s.set("camera", true);
        assert!(s.accepts("camera") && !s.accepts("screen"));
        s.set("camera", false);
        assert!(
            !s.accepts("camera"),
            "a queued preview after stop is dropped"
        );
        s.set("screen", true);
        assert!(s.accepts("screen"));
    }

    #[test]
    fn a_remote_tile_goes_when_its_track_is_gone() {
        let tile = |id: &str, conn: &str, kind, local| {
            (
                id.to_owned(),
                (
                    TileRef {
                        id: id.to_owned(),
                        kind,
                        connection_id: conn.to_owned(),
                        local,
                    },
                    Picture::from_rgba(2, 2, vec![0; 16]),
                ),
            )
        };
        let mut pics: HashMap<String, (TileRef, Picture)> = [
            tile("c2/screen", "c2", TileKind::Screen, false),
            tile("c2/camera", "c2", TileKind::Camera, false),
            tile("c1/camera", "c1", TileKind::Camera, true),
        ]
        .into_iter()
        .collect();
        // c2 stopped sharing: the host's tracks no longer list its screen.
        let tracks = [("c2".to_owned(), "camera".to_owned())];
        let mut gone = HashMap::new();
        let t0 = Instant::now();
        keep_live_tiles(&mut pics, &mut gone, &tracks, t0);
        assert_eq!(pics.len(), 3, "a track missing for a moment keeps its tile");
        let later = t0 + TILE_GRACE;
        keep_live_tiles(&mut pics, &mut gone, &tracks, later);
        let mut left: Vec<&str> = pics.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["c1/camera", "c2/camera"], "the own preview stays");
        keep_live_tiles(&mut pics, &mut gone, &[], later);
        assert_eq!(pics.len(), 2);
        keep_live_tiles(&mut pics, &mut gone, &[], later + TILE_GRACE);
        assert_eq!(pics.keys().collect::<Vec<_>>(), ["c1/camera"]);
    }

    #[test]
    fn a_tile_whose_track_comes_back_in_time_stays() {
        let mut pics: HashMap<String, (TileRef, Picture)> = [(
            "c2/screen".to_owned(),
            (
                TileRef {
                    id: "c2/screen".to_owned(),
                    kind: TileKind::Screen,
                    connection_id: "c2".to_owned(),
                    local: false,
                },
                Picture::from_rgba(2, 2, vec![0; 16]),
            ),
        )]
        .into_iter()
        .collect();
        let mut gone = HashMap::new();
        let t0 = Instant::now();
        keep_live_tiles(&mut pics, &mut gone, &[], t0);
        let back = [("c2".to_owned(), "screen".to_owned())];
        keep_live_tiles(&mut pics, &mut gone, &back, t0 + TILE_GRACE / 2);
        keep_live_tiles(&mut pics, &mut gone, &[], t0 + TILE_GRACE);
        assert_eq!(
            pics.len(),
            1,
            "the timer restarts once the track was seen again"
        );
    }

    #[test]
    fn three_failed_sender_checks_in_a_row_make_a_sender_not_verified_until_a_good_frame() {
        let mut c = MismatchCounter::new(3);
        assert!(!note_verification(&mut c, "c2", "camera", false));
        assert!(!note_verification(&mut c, "c2", "camera", false));
        assert!(
            note_verification(&mut c, "c2", "camera", false),
            "flips at the third"
        );
        assert!(
            !note_verification(&mut c, "c2", "camera", false),
            "no flip after"
        );
        assert_eq!(c.bad(), ["c2"]);
        assert!(
            !note_verification(&mut c, "c2", "audio", true),
            "good audio does not clear bad video"
        );
        assert_eq!(c.bad(), ["c2"]);
        assert!(note_verification(&mut c, "c2", "camera", true));
        assert!(c.bad().is_empty());
        assert!(!note_verification(&mut c, "c2", "camera", true));
    }

    fn tile(id: &str) -> TileRef {
        TileRef {
            id: id.to_owned(),
            kind: TileKind::Camera,
            connection_id: "c2".to_owned(),
            local: false,
        }
    }

    fn frame(luma: u8) -> Arc<harmony_media::VideoFrame> {
        Arc::new(harmony_media::VideoFrame::filled(2, 2, luma))
    }

    #[test]
    fn a_tile_converts_at_most_every_66_ms_but_the_last_frame_always_follows() {
        let mut feed = TileFeed::default();
        let t0 = Instant::now();
        assert_eq!(feed.offer(tile("c2/camera"), frame(1), t0), Offer::Now);
        assert!(feed.take("c2/camera", t0).is_some());
        feed.finish("c2/camera", 1, t0);
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(
            feed.offer(tile("c2/camera"), frame(2), t1),
            Offer::Later(Duration::from_millis(56))
        );
        // Frames meanwhile only replace the stored one; no further conversion is asked for.
        let t2 = t0 + Duration::from_millis(20);
        assert_eq!(feed.offer(tile("c2/camera"), frame(3), t2), Offer::Held);
        let (_, last, _) = feed.take("c2/camera", t0 + TILE_EVERY).unwrap();
        assert_eq!(last.y[0], 3, "the newest frame, not the first held one");
        assert!(feed.take("c2/camera", t0 + TILE_EVERY).is_none());
    }

    #[test]
    fn only_one_conversion_runs_per_tile_and_the_frame_that_came_meanwhile_follows() {
        let mut feed = TileFeed::default();
        let t0 = Instant::now();
        assert_eq!(feed.offer(tile("c2/camera"), frame(1), t0), Offer::Now);
        let (_, _, seq1) = feed.take("c2/camera", t0).unwrap();
        // The conversion runs for a long time: later frames, even when due, wait for it.
        let late = t0 + Duration::from_millis(500);
        assert_eq!(feed.offer(tile("c2/camera"), frame(2), late), Offer::Held);
        assert_eq!(feed.offer(tile("c2/camera"), frame(3), late), Offer::Held);
        let (shown, next) = feed.finish("c2/camera", seq1, late);
        assert!(shown);
        assert_eq!(next, Offer::Now, "the newest frame is converted next");
        let (_, f, _) = feed.take("c2/camera", late).unwrap();
        assert_eq!(f.y[0], 3);
    }

    #[test]
    fn an_older_conversion_never_overwrites_a_newer_picture() {
        let mut feed = TileFeed::default();
        let t0 = Instant::now();
        feed.offer(tile("c2/camera"), frame(1), t0);
        let (_, _, old) = feed.take("c2/camera", t0).unwrap();
        // The tile was reset (a new engine) and a newer frame was converted first.
        feed.busy.clear();
        feed.armed.clear();
        feed.offer(tile("c2/camera"), frame(2), t0);
        let (_, _, new) = feed.take("c2/camera", t0).unwrap();
        assert!(new > old);
        assert!(feed.finish("c2/camera", new, t0).0);
        assert!(
            !feed.finish("c2/camera", old, t0).0,
            "the older one is dropped"
        );
    }

    #[test]
    fn each_tile_has_its_own_throttle() {
        let mut feed = TileFeed::default();
        let t0 = Instant::now();
        assert_eq!(feed.offer(tile("a/camera"), frame(1), t0), Offer::Now);
        feed.take("a/camera", t0);
        feed.finish("a/camera", 1, t0);
        let t1 = t0 + Duration::from_millis(5);
        assert_eq!(feed.offer(tile("b/screen"), frame(1), t1), Offer::Now);
        assert!(matches!(
            feed.offer(tile("a/camera"), frame(2), t1),
            Offer::Later(_)
        ));
    }

    fn engine(audio: harmony_media::fake::FakeAudio) -> MediaEngine {
        let video = Arc::new(harmony_media::fake::FakeVideo::new(640, 360, 30));
        let mut config = harmony_media::EngineConfig::new(
            Arc::new(audio),
            video.clone(),
            video,
            harmony_media::codec::native().unwrap(),
        );
        config.bind = "127.0.0.1".parse().unwrap();
        MediaEngine::start(config, "c1", Arc::new(Vec::new))
            .unwrap()
            .0
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_member_without_a_microphone_is_muted_in_the_engine_too() {
        let mut v = Vs::new(ChosenDevices::default());
        let e = engine(harmony_media::fake::FakeAudio::tone(0.0).without_input());
        v.engine = Some(e.clone());
        v.sync_engine();
        assert!(!e.is_muted());
        assert!(v.mute_for_no_mic(), "the room is told");
        assert!(v.self_mute && e.is_muted(), "UI and engine agree");
        assert!(!v.mute_for_no_mic(), "told once");
        // Un-muting by hand, then deafening, keeps the engine in step.
        v.self_mute = false;
        v.sync_engine();
        assert!(!e.is_muted());
        v.self_deaf = true;
        v.sync_engine();
        assert!(e.is_muted());
    }

    #[test]
    fn a_rejoin_announces_the_mute_the_host_does_not_know() {
        let mut v = Vs::new(ChosenDevices::default());
        assert_eq!(v.rejoin_announcement(false, false), None, "nothing to say");
        v.self_mute = true;
        assert_eq!(v.rejoin_announcement(false, false), Some((true, false)));
        assert_eq!(v.rejoin_announcement(true, false), None, "host agrees");
        v.self_deaf = true;
        assert_eq!(v.rejoin_announcement(true, false), Some((true, true)));
        v.self_mute = false;
        assert_eq!(
            v.rejoin_announcement(true, true),
            None,
            "deaf implies muted"
        );
    }

    fn call(channel: &str, reconnecting: bool) -> VoiceCallState {
        VoiceCallState {
            channel_id: channel.into(),
            reconnecting,
            self_mute: false,
            self_deaf: false,
        }
    }

    #[test]
    fn the_call_stays_on_screen_while_it_reconnects_and_follows_a_move() {
        use crate::voice::MediaConn;
        let up = MediaStatus {
            state: MediaConn::Connected,
            keys_ready: true,
        };
        let lost = MediaStatus {
            state: MediaConn::Closed,
            keys_ready: false,
        };
        let (ch, phase) = call_view(Some(&call("a", false)), up);
        assert_eq!((ch.as_deref(), phase), (Some("a"), CallPhase::Connected));
        // The engine is gone (closed for the rejoin), core still has the call: reconnecting.
        let (ch, phase) = call_view(Some(&call("a", true)), lost);
        assert_eq!((ch.as_deref(), phase), (Some("a"), CallPhase::Reconnecting));
        // After a move the room is the new one.
        let (ch, _) = call_view(Some(&call("b", true)), lost);
        assert_eq!(ch.as_deref(), Some("b"));
        // Core gave up: no call.
        assert_eq!(call_view(None, lost).0, None);
    }

    #[test]
    fn a_camera_or_share_cannot_start_without_a_connection() {
        assert_eq!(
            capture_blocked(None, false),
            Some("Join a voice channel first.")
        );
        assert!(capture_blocked(Some(&call("a", true)), false).is_some());
        assert!(capture_blocked(Some(&call("a", true)), true).is_some());
        assert!(capture_blocked(Some(&call("a", false)), false).is_some());
        assert_eq!(capture_blocked(Some(&call("a", false)), true), None);
    }

    /// The host as the tests want it.
    struct FakeHost {
        channel: Option<String>,
        answer: Answer,
        left: Mutex<Vec<String>>,
    }
    enum Answer {
        Ok,
        Fail,
        Hang,
    }
    impl CallHost for FakeHost {
        fn call_channel(&self) -> Option<String> {
            self.channel.clone()
        }
        fn leave<'a>(
            &'a self,
            channel: &'a str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = std::result::Result<(), String>> + Send + 'a>,
        > {
            self.left.lock().unwrap().push(channel.to_owned());
            Box::pin(async move {
                match self.answer {
                    Answer::Ok => Ok(()),
                    Answer::Fail => Err("503".to_owned()),
                    Answer::Hang => std::future::pending().await,
                }
            })
        }
    }
    fn host(channel: Option<&str>, answer: Answer) -> FakeHost {
        FakeHost {
            channel: channel.map(str::to_owned),
            answer,
            left: Mutex::new(Vec::new()),
        }
    }

    /// A call state with a running engine, a camera on and a screen share on.
    fn in_call() -> (Mutex<Vs>, MediaEngine) {
        let e = engine(harmony_media::fake::FakeAudio::tone(0.0));
        let mut v = Vs::new(ChosenDevices::default());
        v.engine = Some(e.clone());
        v.channel = Some("a".into());
        v.camera = true;
        v.screen = true;
        v.sending.set("camera", true);
        v.sending.set("screen", true);
        (Mutex::new(v), e)
    }

    fn released(s: &Mutex<Vs>, e: &MediaEngine) {
        let v = s.lock().unwrap();
        assert!(v.engine.is_none() && v.channel.is_none());
        assert!(!v.camera && !v.screen && !v.sending.camera && !v.sending.screen);
        assert_eq!(
            e.state(),
            harmony_client::chat::MediaState::Closed,
            "the engine (microphone, camera, screen) is closed"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn leaving_a_call_that_is_reconnecting_leaves_its_room_and_clears_the_engine() {
        let (s, e) = in_call();
        let h = host(Some("a"), Answer::Ok);
        assert_eq!(end_call_with(&h, &s, Duration::from_secs(5)).await, Ok(()));
        assert_eq!(
            *h.left.lock().unwrap(),
            ["a"],
            "the call's channel, not voice_own's"
        );
        released(&s, &e);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn leave_clears_the_engine_when_the_host_request_fails() {
        let (s, e) = in_call();
        let h = host(Some("a"), Answer::Fail);
        assert!(end_call_with(&h, &s, Duration::from_secs(5)).await.is_err());
        released(&s, &e);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn leave_clears_the_engine_when_the_host_does_not_answer() {
        let (s, e) = in_call();
        let h = host(Some("a"), Answer::Hang);
        let t = Instant::now();
        assert!(
            end_call_with(&h, &s, Duration::from_millis(100))
                .await
                .is_err()
        );
        assert!(
            t.elapsed() < Duration::from_secs(4),
            "it did not wait for the host"
        );
        released(&s, &e);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sign_out_with_no_call_left_in_core_still_closes_a_stray_engine() {
        // Core gave up (no call state) but the engine is still kept here.
        let (s, e) = in_call();
        let h = host(None, Answer::Hang);
        assert_eq!(
            end_call_with(&h, &s, Duration::from_millis(100)).await,
            Ok(())
        );
        assert!(h.left.lock().unwrap().is_empty());
        released(&s, &e);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_closed_engine_is_dropped_and_a_live_one_kept() {
        let (s, e) = in_call();
        let mut v = s.lock().unwrap();
        let epoch = v.epoch;
        assert!(!v.drop_closed_engine(), "a running engine stays");
        assert_eq!(v.epoch, epoch);
        PeerMedia::close(&e);
        assert!(v.drop_closed_engine());
        assert!(v.engine.is_none() && !v.camera && !v.screen);
        assert_ne!(v.epoch, epoch);
    }

    #[test]
    fn a_camera_or_share_that_finishes_on_an_old_engine_leaves_the_new_calls_flags_alone() {
        let mut v = Vs::new(ChosenDevices::default());
        v.epoch = 4;
        // Started on epoch 3; the rejoin made it 4.
        assert!(!v.finish_capture(3, "screen", true, true));
        assert!(!v.screen && !v.sending.screen);
        assert!(!v.finish_capture(3, "camera", true, true));
        assert!(!v.camera && !v.sending.camera);
        // On the current engine it counts.
        assert!(v.finish_capture(4, "screen", true, true));
        assert!(v.screen && v.sending.screen);
        assert!(v.finish_capture(4, "screen", false, true));
        assert!(!v.screen && !v.sending.screen);
        assert!(
            v.finish_capture(4, "camera", true, false),
            "a failure counts as off"
        );
        assert!(!v.camera);
    }

    #[tokio::test]
    async fn leave_during_the_group_pending_retries_stops_them() {
        let seq = AtomicU64::new(1);
        let tries = AtomicU64::new(0);
        let r = join_retries(&seq, 1, &[1, 1, 1, 1, 1], || async {
            if tries.fetch_add(1, Ordering::SeqCst) == 1 {
                // The user presses Leave while the join waits.
                seq.fetch_add(1, Ordering::SeqCst);
            }
            Err("GROUP_PENDING".to_owned())
        })
        .await;
        assert_eq!(r, Err(LEFT_WHILE_JOINING.to_owned()));
        assert_eq!(
            tries.load(Ordering::SeqCst),
            2,
            "no attempt after the leave"
        );
    }

    #[tokio::test]
    async fn a_pending_group_is_retried_until_it_joins_or_another_error_comes() {
        let seq = AtomicU64::new(1);
        let tries = AtomicU64::new(0);
        let r = join_retries(&seq, 1, &[1; 5], || async {
            if tries.fetch_add(1, Ordering::SeqCst) < 2 {
                Err("GROUP_PENDING".to_owned())
            } else {
                Ok(())
            }
        })
        .await;
        assert_eq!(r, Ok(()));
        assert_eq!(tries.load(Ordering::SeqCst), 3);
        let r = join_retries(&seq, 1, &[1; 5], || async { Err("denied".to_owned()) }).await;
        assert_eq!(r, Err("denied".to_owned()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn leave_during_the_first_join_cancels_that_join() {
        // Core has no call state yet (`call_channel` is None) but a join is under way.
        let s = Mutex::new(Vs::new(ChosenDevices::default()));
        s.lock().unwrap().joining = Some((1, "room".into()));
        let h = host(None, Answer::Ok);
        assert_eq!(end_call_with(&h, &s, Duration::from_secs(5)).await, Ok(()));
        assert_eq!(*h.left.lock().unwrap(), ["room"]);
        assert!(s.lock().unwrap().joining.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_that_succeeds_after_the_leave_is_left_again() {
        let s = Mutex::new(Vs::new(ChosenDevices::default()));
        s.lock().unwrap().joining = Some((1, "room".into()));
        let h = host(None, Answer::Ok);
        // Leave comes while the attempt is held ...
        let _ = end_call_with(&h, &s, Duration::from_secs(5)).await;
        h.left.lock().unwrap().clear();
        // ... and the attempt then succeeds: the call is not kept, its room is left.
        let kept = settle_join(&h, &s, 1, "room", Ok(()), Duration::from_secs(5)).await;
        assert_eq!(kept, Ok(false));
        assert_eq!(*h.left.lock().unwrap(), ["room"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_that_nobody_overtook_is_kept() {
        let s = Mutex::new(Vs::new(ChosenDevices::default()));
        s.lock().unwrap().joining = Some((1, "room".into()));
        let h = host(None, Answer::Ok);
        let kept = settle_join(&h, &s, 1, "room", Ok(()), Duration::from_secs(5)).await;
        assert_eq!(kept, Ok(true));
        assert!(h.left.lock().unwrap().is_empty());
        assert!(s.lock().unwrap().joining.is_none());
        // Core's own "left while joining" is no error and no call.
        let e = Err(LEFT_WHILE_JOINING.to_owned());
        assert_eq!(
            settle_join(&h, &s, 1, "room", e, Duration::from_secs(5)).await,
            Ok(false)
        );
        assert!(
            settle_join(
                &h,
                &s,
                1,
                "room",
                Err("denied".into()),
                Duration::from_secs(5)
            )
            .await
            .is_err()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_older_join_does_not_end_a_newer_join_of_the_same_room() {
        let s = Mutex::new(Vs::new(ChosenDevices::default()));
        let h = host(None, Answer::Ok);
        // Join 2 of the same room replaced join 1: join 1's success leaves nothing.
        s.lock().unwrap().joining = Some((2, "room".into()));
        let kept = settle_join(&h, &s, 1, "room", Ok(()), Duration::from_secs(5)).await;
        assert_eq!(kept, Ok(true));
        assert!(h.left.lock().unwrap().is_empty());
        assert_eq!(
            s.lock().unwrap().joining,
            Some((2, "room".into())),
            "join 2 is still its own"
        );
        // A newer join of another room: the older one's room is left.
        s.lock().unwrap().joining = Some((2, "other".into()));
        let kept = settle_join(&h, &s, 1, "room", Ok(()), Duration::from_secs(5)).await;
        assert_eq!(kept, Ok(false));
        assert_eq!(*h.left.lock().unwrap(), ["room"]);
    }
}
