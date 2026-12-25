// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The engine: a str0m `Rtc` (frame mode) on a UDP socket, driven by a task of its own, with
//! the capture, encode, SFrame and decode pipelines around it.
//!
//! Threads: the driver task owns the socket and polls the `Rtc`; the microphone callback
//! (the audio backend's thread) processes, encodes, encrypts and writes audio; each video track
//! has an encoder thread (capture → scale per simulcast layer → VP8 → SFrame → write); each
//! received video mid has a decoder thread. The `Rtc` sits behind a mutex they all share;
//! nothing blocks while holding it.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use harmony_client::chat::{
    ChatError, ChatResult, IceServer, KeyUpdate, LocalOffer, LocalTrack, MediaState, PeerMedia,
    TrackInfo,
};
use harmony_client::gateway::transport::BoxFuture as CoreFuture;
use harmony_client::sframe::{self, FutureBuffer, TrackSource};
use str0m::bwe::{Bitrate, BweKind};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{
    Direction, Frequency, KeyframeRequestKind, MediaData, MediaKind, MediaTime, Mid, Rid,
    Simulcast, SimulcastLayer,
};
use str0m::net::Receive;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::sync::{Notify, mpsc};

use crate::apm::{Apm, AudioProcessing};
use crate::backend::{
    AudioBackend, CameraBackend, Device, MediaError, ScreenBackend, ScreenOptions, Stream,
    VideoSink,
};
use crate::codec::{AudioDecoder, AudioEncoder, Codecs, VideoEncoder};
use crate::frame::{FRAME_SAMPLES, VideoFrame};
use crate::net::{IceOptions, Impairment, Net, NetIn};
use crate::playout::{Playout, decode_after_loss, level};
use crate::realtime::{offload_capture, render_ahead};
use crate::throttle::{FrameCell, FrameLimiter};

/// Gives the host's current mid → sender map (core's `voice_tracks(channel)`, fed by
/// `rtc.tracks`); the engine asks when it meets a mid it does not know.
pub type TrackLookup = Arc<dyn Fn() -> Vec<TrackInfo> + Send + Sync>;

/// What the engine is made of.
#[derive(Clone)]
pub struct EngineConfig {
    /// Microphone and speakers.
    pub audio: Arc<dyn AudioBackend>,
    /// The camera.
    pub camera: Arc<dyn CameraBackend>,
    /// Screen capture.
    pub screen: Arc<dyn ScreenBackend>,
    /// Opus and VP8.
    pub codecs: Arc<dyn Codecs>,
    /// Echo cancellation, noise suppression, gain control.
    pub processing: AudioProcessing,
    /// The microphone (`None`: the default).
    pub input_device: Option<String>,
    /// The speakers (`None`: the default).
    pub output_device: Option<String>,
    /// The local address of the ICE host candidate; unspecified: the address of the interface
    /// with the default route.
    pub bind: IpAddr,
    /// Opus bit rate (CBR), bit/s.
    pub audio_bitrate: u32,
    /// Transports and candidates: UDP, ICE-TCP, relay only.
    pub ice: IceOptions,
}

impl EngineConfig {
    /// An engine with these backends and codecs, all processing on, default devices, the
    /// default route's address and 32 kbit/s Opus.
    pub fn new(
        audio: Arc<dyn AudioBackend>,
        camera: Arc<dyn CameraBackend>,
        screen: Arc<dyn ScreenBackend>,
        codecs: Arc<dyn Codecs>,
    ) -> Self {
        Self {
            audio,
            camera,
            screen,
            codecs,
            processing: AudioProcessing::default(),
            input_device: None,
            output_device: None,
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            audio_bitrate: 64_000,
            ice: IceOptions::default(),
        }
    }

    /// This platform's devices and codecs (Linux: cpal, the portals, libopus and libvpx).
    ///
    /// # Errors
    ///
    /// [`MediaError::Unsupported`] on platforms without a native media stack yet.
    pub fn system() -> Result<Self, MediaError> {
        #[cfg(target_os = "linux")]
        {
            Ok(Self::new(
                Arc::new(crate::cpal_audio::CpalAudio),
                Arc::new(crate::linux::portal::PortalCamera),
                Arc::new(crate::linux::portal::PortalScreen),
                crate::codec::native()?,
            ))
        }
        #[cfg(windows)]
        {
            Ok(Self::new(
                Arc::new(crate::cpal_audio::CpalAudio),
                Arc::new(crate::windows::camera::MfCamera),
                Arc::new(crate::windows::screen::WgcScreen),
                crate::codec::native()?,
            ))
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Err(MediaError::Unsupported("media engine".into()))
        }
    }
}

/// What the engine tells the application (and, through [`crate::glue`], core).
#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// The send tracks changed: core must make a new offer (`voice_negotiation_needed`).
    NegotiationNeeded,
    /// The connection state changed (`voice_media_state`).
    State(MediaState),
    /// Frames of a newer key epoch arrived: fetch the missed commits
    /// (`voice_media_catch_up`); they are held for up to 500 ms.
    CatchUp,
    /// The SFrame keys of the room arrived (the first set): media can flow and be read.
    KeysReady,
    /// Whether a sender's frames name the member they claim to come from: `verified: false`
    /// with each frame that fails the check (`SourceMismatch`), `true` with the first good frame
    /// after. The application decides how many failures in a row make a sender "not verified".
    Verification {
        /// The sender's connection.
        connection_id: String,
        /// The track the frame was on (`audio`, `camera`, ...): good audio does not vouch for
        /// the same sender's video.
        track: String,
        /// False: a frame of this sender did not match the member named for it.
        verified: bool,
    },
    /// A camera or screen capture ended by itself (unplugged, failed, the shared window was
    /// closed): the engine stopped sending that track's pictures; the application should stop
    /// it (`stop_camera` / `stop_screen`), clear its state and tell the user `reason`.
    CaptureEnded {
        /// `camera` or `screen`.
        track: String,
        /// What happened, for the user.
        reason: String,
    },
    /// The screen share runs without system audio: it could not be captured.
    ScreenAudioUnavailable {
        /// What went wrong.
        reason: String,
    },
    /// No usable microphone and/or speakers (none, no permission): the engine runs without
    /// them, a call without a microphone is listen-only.
    NoAudioDevice {
        /// The microphone could not be opened (the default one neither).
        mic: bool,
        /// The speakers could not be opened (the default ones neither).
        speakers: bool,
    },
    /// A picture of the own camera or screen share as it is being sent (at most about 15 a
    /// second, at most 360 high), for the preview tile.
    Preview {
        /// `camera` or `screen`.
        track: String,
        /// The picture (I420).
        frame: Arc<VideoFrame>,
    },
    /// A decoded picture of a participant's camera or screen.
    Video {
        /// The sender's connection.
        connection_id: String,
        /// `camera` or `screen`.
        track: String,
        /// The picture (I420).
        frame: Arc<VideoFrame>,
    },
    /// The audio level of a participant (0.0 to 1.0, RMS of the last 100 ms), for speaking
    /// indicators and volume meters; about every 100 ms while audio arrives.
    Level {
        /// The sender's connection (`None`: this device's microphone).
        connection_id: Option<String>,
        /// RMS, 0.0 to 1.0.
        level: f32,
    },
}

/// Counters for tests and diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EngineStats {
    /// Audio frames sent (encrypted).
    pub audio_sent: u64,
    /// Frames of the screen share's system audio sent.
    pub screen_audio_sent: u64,
    /// Video frames sent, all layers.
    pub video_sent: u64,
    /// Frames not sent because there were no SFrame keys yet (C-8).
    pub dropped_no_key: u64,
    /// Received frames decrypted.
    pub decrypted: u64,
    /// Received frames that failed to decrypt (any [`harmony_client::sframe::Error`]).
    pub decrypt_failed: u64,
    /// Of those, frames whose SFrame sender is not the member the track claims
    /// (`SourceMismatch`).
    pub source_mismatch: u64,
    /// Audio packets decoded.
    pub audio_decoded: u64,
    /// Of those, packets of a `screen_audio` track.
    pub screen_audio_decoded: u64,
    /// Video pictures decoded.
    pub video_decoded: u64,
    /// Packets sent to the host directly over UDP.
    pub sent_udp: u64,
    /// Packets sent to the host over ICE-TCP.
    pub sent_tcp: u64,
    /// Packets sent to the host through a TURN relay.
    pub sent_relayed: u64,
    /// TURN allocations made.
    pub relay_allocations: u64,
    /// Server-reflexive candidates learnt through STUN.
    pub srflx_candidates: u64,
    /// The bandwidth estimate (bit/s; 0 before the first).
    pub estimate: u64,
    /// The target bit rate of all video layers sent now (bit/s).
    pub video_bitrate: u64,
    /// Camera simulcast layers sent now.
    pub video_layers: u32,
    /// Video keyframes sent, all layers.
    pub keyframes_sent: u64,
    /// Keyframe requests (PLI) received from the host or peer.
    pub keyframe_requests_received: u64,
    /// Keyframe requests (PLI) sent for received video.
    pub keyframe_requests_sent: u64,
    /// Received video frames the decoder refused (no keyframe before them, corrupt).
    pub video_decode_failed: u64,
    /// Received video frames not decoded because one before them was lost (they would show
    /// garbage): skipped until the next keyframe.
    pub video_skipped: u64,
}

/// Simulcast layers of the camera: rid and downscale factor, bit rate (harmony-voice §4.5).
const CAMERA_LAYERS: [(&str, u32, u32); 3] =
    [("q", 4, 150_000), ("h", 2, 500_000), ("f", 1, 1_200_000)];
/// How much simulcast layer `i` of the camera (q, h, f) is scaled down for a `width` x `height`
/// picture, `None`: not sent. A camera of at most 640x360 sends `q` and `h` only (spec 4.5):
/// `h` is the picture itself, `q` half of it.
fn camera_factor(i: usize, width: u32, height: u32) -> Option<u32> {
    if width <= 640 && height <= 360 {
        [Some(2), Some(1), None][i]
    } else {
        Some(CAMERA_LAYERS[i].1)
    }
}

/// How many camera layers a `width` x `height` picture has.
fn camera_layer_count(width: u32, height: u32) -> usize {
    (0..CAMERA_LAYERS.len())
        .filter(|&i| camera_factor(i, width, height).is_some())
        .count()
}

/// The screen share's bit rate at `fps`.
fn screen_rate(fps: u32) -> u32 {
    if fps > 30 { 4_000_000 } else { 2_500_000 }
}
/// The bandwidth estimate to start from (str0m probes up from there).
const INITIAL_ESTIMATE: u64 = 1_000_000;
/// The lowest rates worth sending: the camera's smallest layer, a screen share.
const MIN_CAMERA: u32 = 50_000;
const MIN_SCREEN: u32 = 150_000;
/// System audio of a screen share: mono Opus at this rate, lowered on a poor link.
const SCREEN_AUDIO_RATE: u32 = 64_000;
const MIN_SCREEN_AUDIO: u32 = 24_000;

/// What the bandwidth estimate allows now (harmony-voice §4.5): a rate per camera layer
/// (`None`: the layer is not sent), the screen's rate, Opus's.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rates {
    /// The last estimate (bit/s; 0: none yet, send everything at its nominal rate).
    estimate: u64,
    camera_on: bool,
    /// A video track was installed in this call before (the estimate then came with video).
    video_started: bool,
    /// The screen share's nominal rate while it runs.
    screen_nominal: Option<u32>,
    /// The screen share carries system audio.
    screen_audio_on: bool,
    /// How many of the camera's layers the picture has (a small one has no `f`).
    camera_layers: usize,
    camera: [Option<u32>; 3],
    screen: u32,
    audio: u32,
    /// The system audio of the screen share (0: none).
    screen_audio: u32,
}

impl Rates {
    /// Splits the estimate: audio first (lowered on a very poor link), then the screen share,
    /// then the camera's layers from the smallest up; a layer that does not fit is dropped
    /// with all above it.
    fn allocate(&mut self, audio_max: u32) {
        let estimate = if self.estimate == 0 {
            u64::from(u32::MAX)
        } else {
            self.estimate
        };
        // Headroom for packet overhead, RTCP and retransmissions.
        let mut budget = u32::try_from(estimate * 85 / 100).unwrap_or(u32::MAX);
        self.audio = match budget {
            0..100_000 => 16_000,
            100_000..300_000 => 24_000,
            _ => audio_max,
        }
        .min(audio_max);
        budget = budget.saturating_sub(self.audio + 8_000);
        self.screen_audio = if self.screen_audio_on {
            budget.clamp(MIN_SCREEN_AUDIO, SCREEN_AUDIO_RATE)
        } else {
            0
        };
        budget = budget.saturating_sub(self.screen_audio);
        self.screen = self
            .screen_nominal
            .map_or(0, |n| budget.clamp(MIN_SCREEN, n));
        budget = budget.saturating_sub(self.screen);
        self.camera = [None; 3];
        if self.camera_on {
            for (i, &(_, _, nominal)) in CAMERA_LAYERS.iter().enumerate().take(self.camera_layers) {
                if i == 0 {
                    self.camera[0] = Some(budget.clamp(MIN_CAMERA, nominal));
                } else if budget >= nominal {
                    self.camera[i] = Some(nominal);
                } else {
                    break;
                }
                budget = budget.saturating_sub(nominal);
            }
        }
    }

    /// What str0m should keep sending (padding where media falls short): what is allocated
    /// plus the next camera layer that does not fit yet, so the estimate can grow to it even
    /// while the encoders send less than their targets (a still picture).
    fn minimum(&self) -> u64 {
        let next = if self.camera_on {
            CAMERA_LAYERS
                .iter()
                .take(self.camera_layers)
                .zip(self.camera)
                .find(|(_, r)| r.is_none())
                .map_or(0, |(l, _)| l.2)
        } else {
            0
        };
        let camera: u32 = self.camera.iter().flatten().sum();
        u64::from(self.audio + self.screen_audio + self.screen + camera + next)
    }

    /// What all of it would take at the nominal rates: what str0m should probe for.
    fn desired(&self, audio_max: u32) -> u64 {
        let camera: u32 = CAMERA_LAYERS
            .iter()
            .take(self.camera_layers)
            .map(|l| l.2)
            .sum();
        let video = self.screen_nominal.unwrap_or(0) + if self.camera_on { camera } else { 0 };
        let screen_audio = if self.screen_audio_on {
            SCREEN_AUDIO_RATE
        } else {
            0
        };
        u64::from(audio_max + screen_audio + video) * 115 / 100
    }
}

/// The camera's largest layer.
const CAMERA_MAX: (u32, u32) = (1280, 720);
/// The screen share's largest layer (spec 4.3).
const SCREEN_MAX: (u32, u32) = (1920, 1080);
/// How long frames of a future epoch wait for their keys (§6.4).
const FUTURE_HOLD_MS: u64 = 500;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn protocol(e: impl std::fmt::Display) -> ChatError {
    ChatError::Protocol(e.to_string())
}

/// A send track's transceiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SendTrack {
    mid: Mid,
    track: &'static str,
}

/// The SDP side: which tracks are wanted, offered, negotiated.
#[derive(Default)]
struct Signalling {
    /// The offer made last, until its answer.
    pending: Option<SdpPendingOffer>,
    /// Send tracks the pending offer adds or turns back on.
    pending_tracks: Vec<SendTrack>,
    /// Send tracks the pending offer turns inactive: the answer moves exactly these (the wanted
    /// set may have changed since the offer was made).
    pending_stopped: Vec<SendTrack>,
    /// Negotiated send tracks.
    tracks: Vec<SendTrack>,
    /// Negotiated transceivers turned inactive (a stopped camera), reused when it restarts.
    inactive: Vec<SendTrack>,
    /// What should be sent: `audio`, plus `camera` and `screen` while they run.
    want: Vec<&'static str>,
}

/// A running camera or screen share.
struct VideoPipe {
    _capture: Stream,
    /// Keyframe wanted, per layer (rid; `None` for a single encoding).
    keyframe: Arc<Mutex<Vec<Option<String>>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for VideoPipe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The system audio capture of a share being started.
struct ScreenAudio {
    stream: Stream,
    /// Replaces the running share's echo canceller once the share is installed.
    apm: Apm,
    /// Set when the share is installed: until then the capture sends nothing.
    live: Arc<AtomicBool>,
}

/// A received frame waiting for its keys.
struct Held {
    data: MediaData,
}

/// The sframe receiver, the frames held for keys, when a key catch-up was last asked for, and
/// since when video frames of each mid are held.
type ReceiverState = (sframe::Receiver, FutureBuffer<Held>, u64, HashMap<Mid, u64>);

/// Sees the datagrams the engine sends (tests).
pub type WireTap = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// A received video mid's decoder queue, the layer taken, whether a frame was lost since the last
/// one queued (the next one carries it to the decoder), and the sender's `source/track` it was
/// made for.
type VideoRx = (
    std_mpsc::SyncSender<(Vec<u8>, bool)>,
    Option<Rid>,
    bool,
    String,
);

/// Receive-side state, touched by the driver only.
#[derive(Default)]
struct Receiving {
    known: HashMap<Mid, TrackInfo>,
    audio: HashMap<Mid, Box<dyn AudioDecoder>>,
    /// The last RTP sequence number received per audio mid, to count lost packets.
    audio_seq: HashMap<Mid, u64>,
    /// Per received video mid: the decoder thread's queue, the layer taken, and the flag that a
    /// frame was lost before reaching it (it then skips to the next keyframe).
    video: HashMap<Mid, VideoRx>,
    levels: HashMap<String, (Vec<i16>, u32)>,
    /// Mids pruned as no longer receiving: a frame of one still in flight must not make a
    /// decoder for it again.
    stopped: HashSet<Mid>,
}

impl Receiving {
    /// Forgets the mids `alive` rejects: their decoders go and the decode threads end with their
    /// queues (the host never reuses a mid, so each stopped camera would leave one behind).
    /// `live_sources` are the senders that still have a receive mid: the others' level meters go.
    fn prune(&mut self, alive: impl Fn(Mid) -> bool, live_sources: &HashSet<String>) {
        let seen: HashSet<Mid> = self
            .audio
            .keys()
            .chain(self.audio_seq.keys())
            .chain(self.video.keys())
            .chain(self.known.keys())
            .copied()
            .collect();
        self.stopped.extend(seen.into_iter().filter(|m| !alive(*m)));
        self.stopped.retain(|m| !alive(*m));
        self.audio.retain(|m, _| alive(*m));
        self.audio_seq.retain(|m, _| alive(*m));
        self.video.retain(|m, _| alive(*m));
        self.levels.retain(|s, _| live_sources.contains(s));
    }
}

/// Whether the connection still receives on `mid` (the host has not stopped it).
fn receives(rtc: &Rtc, mid: Mid) -> bool {
    rtc.media(mid).is_some_and(|m| m.direction().is_receiving())
}

struct Inner {
    /// The call is being left: see [`PeerMedia::stop_sending`].
    hung_up: AtomicBool,
    conn: String,
    /// The zero of the video RTP clock: a camera or share that restarts keeps counting up (its
    /// mid and SSRC stay), so receivers see no jump back in time.
    epoch: Instant,
    config: EngineConfig,
    tracks: TrackLookup,
    events: mpsc::UnboundedSender<EngineEvent>,
    rtc: Mutex<Rtc>,
    /// Sockets, connections, STUN and TURN; locked after `rtc` when both are.
    net: Mutex<Net>,
    wake: Notify,
    sig: Mutex<Signalling>,
    state: Mutex<MediaState>,
    stats: Mutex<EngineStats>,
    sender: Mutex<sframe::Sender>,
    receiver: Mutex<ReceiverState>,
    receiving: Mutex<Receiving>,
    muted: AtomicBool,
    deafened: AtomicBool,
    /// A remote description was applied: str0m's ICE agent leaves `New` on its first timeout
    /// whatever happened, which is not yet connecting to anyone.
    negotiated: AtomicBool,
    closed: AtomicBool,
    playout: Playout,
    apm: Mutex<Apm>,
    /// Echo cancellation of the screen share's system audio against what the speakers play (the
    /// monitor of the output also carries the call itself); present while a share has audio.
    screen_apm: Mutex<Option<Apm>>,
    /// The microphone and the speakers now in use (`None`: the default); they change during a
    /// call.
    devices: Mutex<(Option<String>, Option<String>)>,
    /// The RTP clock of the voice (samples sent), kept across microphone switches.
    mic_clock: AtomicU64,
    /// The system audio's RTP clock (samples at 48 kHz), for the whole call.
    screen_clock: AtomicU64,
    /// The microphone stream allowed to send (a new one takes over when it is open), and the
    /// last id given out.
    mic_active: AtomicU64,
    mic_ids: AtomicU64,
    /// Held by a microphone or speaker switch while it opens the device.
    switching: Mutex<()>,
    /// Frames that waited for keys and may be decrypted now, to be handled by the driver before
    /// anything newer (in order).
    replay: Mutex<Vec<MediaData>>,
    /// (Sender, track) pairs whose last frame did not match their named member.
    mismatching: Mutex<HashSet<(String, String)>>,
    keys_ready: AtomicBool,
    mic: Mutex<Option<Stream>>,
    speakers: Mutex<Option<Stream>>,
    /// The system audio capture of a screen share.
    screen_audio: Mutex<Option<Stream>>,
    video: Mutex<HashMap<&'static str, VideoPipe>>,
    /// Bit rates from the bandwidth estimate.
    rates: Mutex<Rates>,
    /// New STUN/TURN servers for the driver.
    ice_servers: Mutex<Option<Vec<IceServer>>>,
}

/// The desktop's `PeerConnection` with the room's host. Cheap to clone.
///
/// Made by [`MediaEngine::start`] (or [`crate::glue::factory`] for `voice_join`). Core calls
/// the [`PeerMedia`] methods; the application calls [`set_muted`](Self::set_muted),
/// [`set_deafened`](Self::set_deafened), [`start_camera`](Self::start_camera),
/// [`start_screen`](Self::start_screen) and their `stop_*`, and reads the [`EngineEvent`]s.
/// Layer choices of received video go through core (`ChatClient::voice_subscribe`).
#[derive(Clone)]
pub struct MediaEngine {
    inner: Arc<Inner>,
}

/// The address of the interface with the default route (no packet is sent).
fn default_route_ip() -> IpAddr {
    StdUdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |a| a.ip())
}

impl MediaEngine {
    /// Starts an engine for the connection `connection_id`: binds its UDP socket, opens the
    /// speakers and the microphone (sending starts once SFrame keys arrive). `tracks` names the
    /// senders of received mids. Events come on the returned channel. Must run inside a tokio
    /// runtime.
    ///
    /// # Errors
    ///
    /// The socket, a device or a codec cannot be opened.
    pub fn start(
        config: EngineConfig,
        connection_id: &str,
        tracks: TrackLookup,
    ) -> Result<(Self, mpsc::UnboundedReceiver<EngineEvent>), MediaError> {
        let ip = if config.bind.is_unspecified() {
            default_route_ip()
        } else {
            config.bind
        };
        let (mut net, net_rx) = Net::new(config.ice.clone(), ip)?;
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp8(true)
            .enable_bwe(Some(Bitrate::bps(INITIAL_ESTIMATE)))
            .build(Instant::now());
        for c in net.take_candidates() {
            rtc.add_local_candidate(c);
        }
        let (events, rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            conn: connection_id.to_owned(),
            epoch: Instant::now(),
            apm: Mutex::new(Apm::new(config.processing)),
            screen_apm: Mutex::new(None),
            devices: Mutex::new((config.input_device.clone(), config.output_device.clone())),
            mic_clock: AtomicU64::new(0),
            screen_clock: AtomicU64::new(0),
            mic_active: AtomicU64::new(0),
            mic_ids: AtomicU64::new(0),
            switching: Mutex::new(()),
            replay: Mutex::default(),
            mismatching: Mutex::default(),
            keys_ready: AtomicBool::new(false),
            config,
            tracks,
            events,
            rtc: Mutex::new(rtc),
            net: Mutex::new(net),
            wake: Notify::new(),
            sig: Mutex::new(Signalling {
                want: vec!["audio"],
                ..Signalling::default()
            }),
            state: Mutex::new(MediaState::New),
            stats: Mutex::default(),
            sender: Mutex::default(),
            receiver: Mutex::new((
                sframe::Receiver::new(),
                FutureBuffer::new(),
                0,
                HashMap::new(),
            )),
            receiving: Mutex::default(),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            negotiated: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            hung_up: AtomicBool::new(false),
            playout: Playout::default(),
            mic: Mutex::new(None),
            speakers: Mutex::new(None),
            screen_audio: Mutex::new(None),
            video: Mutex::default(),
            ice_servers: Mutex::default(),
            rates: Mutex::new(Rates {
                estimate: 0,
                camera_on: false,
                video_started: false,
                screen_nominal: None,
                screen_audio_on: false,
                camera_layers: CAMERA_LAYERS.len(),
                screen_audio: 0,
                camera: [None; 3],
                screen: 0,
                audio: 0,
            }),
        });
        inner.reallocate(None);
        // No usable microphone or speakers is no reason not to join: a saved device that is gone
        // falls back to the default one, and without any the call is listen-only (or silent).
        let speakers = Inner::open_speakers(&inner)
            .or_else(|e| {
                let saved = inner.devices.lock().unwrap().1.take();
                saved.map_or(Err(e), |_| Inner::open_speakers(&inner))
            })
            .ok();
        let mic = Inner::open_mic(&inner)
            .or_else(|e| {
                let saved = inner.devices.lock().unwrap().0.take();
                saved.map_or(Err(e), |_| Inner::open_mic(&inner))
            })
            .ok();
        if speakers.is_none() || mic.is_none() {
            inner.emit(EngineEvent::NoAudioDevice {
                mic: mic.is_none(),
                speakers: speakers.is_none(),
            });
        }
        // Only the microphone that is open sends.
        if let Some((_, id)) = &mic {
            inner.mic_active.store(*id, Ordering::SeqCst);
        }
        *inner.speakers.lock().unwrap() = speakers;
        *inner.mic.lock().unwrap() = mic.map(|(stream, _)| stream);
        tokio::spawn(drive(Arc::downgrade(&inner), net_rx));
        Ok((Self { inner }, rx))
    }

    /// Whether the microphone is muted.
    #[must_use]
    pub fn is_muted(&self) -> bool {
        self.inner.muted.load(Ordering::SeqCst)
    }

    /// Mutes the microphone (nothing is sent; the stream stays open).
    pub fn set_muted(&self, muted: bool) {
        self.inner.muted.store(muted, Ordering::SeqCst);
    }

    /// Switches the microphone (`None`: the default) while the call goes on. The new one is
    /// opened first: when that fails the old one keeps running.
    ///
    /// # Errors
    ///
    /// No such device, or it cannot be opened.
    pub fn set_input_device(&self, device: Option<String>) -> Result<(), MediaError> {
        // One switch at a time, in the order chosen: a slow one cannot be overtaken by a later
        // one, and the stream that sends is the one that was opened.
        let _one_at_a_time = self.inner.switching.lock().unwrap();
        let old = std::mem::replace(&mut self.inner.devices.lock().unwrap().0, device);
        let mic = Inner::open_mic(&self.inner);
        match mic {
            Ok((m, id)) => {
                // The new stream sends from now on; the old one is silent until it is dropped.
                self.inner.mic_active.store(id, Ordering::SeqCst);
                // `close` sets `closed` before it takes the stream out: under this lock a
                // stream that finished opening after the close is dropped, not kept.
                let mut slot = self.inner.mic.lock().unwrap();
                if self.inner.over() {
                    drop(slot);
                    drop(m);
                    return Err(closed_error());
                }
                let previous = slot.replace(m);
                drop(slot);
                drop(previous);
                Ok(())
            }
            Err(e) => {
                self.inner.devices.lock().unwrap().0 = old;
                Err(e)
            }
        }
    }

    /// Switches the speakers (`None`: the default) while the call goes on; the old ones keep
    /// playing when the new ones cannot be opened.
    ///
    /// # Errors
    ///
    /// No such device, or it cannot be opened.
    pub fn set_output_device(&self, device: Option<String>) -> Result<(), MediaError> {
        let _one_at_a_time = self.inner.switching.lock().unwrap();
        let old = std::mem::replace(&mut self.inner.devices.lock().unwrap().1, device);
        match Inner::open_speakers(&self.inner) {
            Ok(s) => {
                let mut slot = self.inner.speakers.lock().unwrap();
                if self.inner.over() {
                    drop(slot);
                    drop(s);
                    return Err(closed_error());
                }
                let previous = slot.replace(s);
                drop(slot);
                drop(previous);
                Ok(())
            }
            Err(e) => {
                self.inner.devices.lock().unwrap().1 = old;
                Err(e)
            }
        }
    }

    /// Sets the volume (0.0 mute to 1.0) of the screen share audio received from `connection_id`.
    pub fn set_screen_volume(&self, connection_id: &str, gain: f32) {
        self.inner.playout.set_screen_gain(connection_id, gain);
    }

    /// Plays `samples` (48 kHz mono) as if `source` had sent them (tests).
    #[doc(hidden)]
    pub fn inject_playout_for_tests(&self, source: &str, samples: &[i16]) {
        self.inner.playout.push(source, "audio", samples, None);
    }

    /// Deafens: nothing is played.
    pub fn set_deafened(&self, deafened: bool) {
        self.inner.deafened.store(deafened, Ordering::SeqCst);
    }

    /// Starts the camera and adds a simulcast `camera` track (`q`, `h`, `f`); core renegotiates.
    ///
    /// # Errors
    ///
    /// The camera cannot be opened.
    pub async fn start_camera(&self, device: Option<String>) -> Result<(), MediaError> {
        let camera = self.inner.config.camera.clone();
        self.start_video("camera", move |sink| camera.open(device, sink))
            .await
    }

    /// Switches to another camera (`None`: the default) while one runs, or starts it. The new
    /// camera is opened first: when that fails the running one stays.
    ///
    /// # Errors
    ///
    /// The camera cannot be opened.
    pub async fn switch_camera(&self, device: Option<String>) -> Result<(), MediaError> {
        self.start_camera(device).await
    }

    /// The cameras to choose from for [`start_camera`](Self::start_camera) (empty: only the
    /// default one; ask again when a camera was plugged in).
    ///
    /// # Errors
    ///
    /// The camera permission was denied, or listing failed.
    pub async fn cameras(&self) -> Result<Vec<Device>, MediaError> {
        self.inner.config.camera.list().await
    }

    /// Whether a camera is being sent (what the engine really runs, whatever a start that just
    /// failed or was ignored said).
    #[must_use]
    pub fn camera_running(&self) -> bool {
        self.inner.video.lock().unwrap().contains_key("camera")
    }

    /// Whether a screen share is being sent.
    #[must_use]
    pub fn screen_running(&self) -> bool {
        self.inner.video.lock().unwrap().contains_key("screen")
    }

    /// Stops the camera; its track goes inactive with the next offer.
    pub fn stop_camera(&self) {
        self.stop_video("camera");
    }

    /// Starts a screen share (`screen` track, one encoding); core renegotiates.
    ///
    /// # Errors
    ///
    /// The user cancelled, or capture failed.
    pub async fn start_screen(&self, options: ScreenOptions) -> Result<(), MediaError> {
        self.ensure_open()?;
        let screen = self.inner.config.screen.clone();
        let fps = options.fps;
        // The system audio first. When the backend cannot capture it, the share starts without
        // sound and says so.
        let audio = if options.audio {
            match Inner::open_screen_audio(&self.inner, &*screen) {
                Ok(a) => Some(a),
                Err(e) => {
                    self.inner.emit(EngineEvent::ScreenAudioUnavailable {
                        reason: e.to_string(),
                    });
                    None
                }
            }
        } else {
            None
        };
        let pipe = self
            .start_video_pipe(
                "screen",
                fps,
                options.max_height.min(SCREEN_MAX.1),
                move |sink| screen.open(options, sink),
            )
            .await?;
        {
            let mut rates = self.inner.rates.lock().unwrap();
            rates.screen_nominal = Some(screen_rate(fps));
            rates.screen_audio_on = audio.is_some();
        }
        let previous = {
            let mut slot = self.inner.screen_audio.lock().unwrap();
            if self.inner.over() {
                drop(slot);
                drop((audio, pipe));
                return Err(closed_error());
            }
            // Only now the new share's sound and echo canceller replace the old ones.
            let (stream, apm, live) = match audio {
                Some(a) => (Some(a.stream), Some(a.apm), Some(a.live)),
                None => (None, None, None),
            };
            *self.inner.screen_apm.lock().unwrap() = apm;
            if let Some(live) = live {
                live.store(true, Ordering::SeqCst);
            }
            std::mem::replace(&mut *slot, stream)
        };
        drop(previous);
        self.install("screen", pipe)
    }

    /// Stops the screen share.
    pub fn stop_screen(&self) {
        self.stop_video("screen");
    }

    /// Whether the running share's system audio has its echo canceller (tests).
    #[doc(hidden)]
    #[must_use]
    pub fn screen_echo_cancel_active(&self) -> bool {
        self.inner.screen_apm.lock().unwrap().is_some()
    }

    /// Which echo canceller the running share's system audio has (tests: a fresh one after a
    /// cancelled picker would be a different number).
    #[doc(hidden)]
    #[must_use]
    pub fn screen_echo_cancel_id(&self) -> Option<u64> {
        self.inner.screen_apm.lock().unwrap().as_ref().map(Apm::id)
    }

    /// Sees every datagram the engine sends, as it goes out (tests read the RTP headers).
    #[doc(hidden)]
    pub fn tap_wire(&self, tap: WireTap) {
        self.inner.net.lock().unwrap().tap = Some(tap);
    }

    /// The system audio's RTP clock in samples (tests).
    #[doc(hidden)]
    #[must_use]
    pub fn screen_audio_clock(&self) -> u64 {
        self.inner.screen_clock.load(Ordering::SeqCst)
    }

    /// Simulates a bad link (tests): sending beyond its rate drops packets. `None` lifts it.
    #[doc(hidden)]
    pub fn set_impairment(&self, impairment: Option<Impairment>) {
        let now = Instant::now();
        self.inner
            .net
            .lock()
            .unwrap()
            .set_impairment(impairment, now);
        self.inner.wake.notify_one();
    }

    /// The counters so far.
    #[must_use]
    pub fn stats(&self) -> EngineStats {
        let net = self.inner.net.lock().unwrap().stats;
        EngineStats {
            sent_udp: net.sent_udp,
            sent_tcp: net.sent_tcp,
            sent_relayed: net.sent_relayed,
            relay_allocations: net.relay_allocations,
            srflx_candidates: net.srflx_candidates,
            ..*self.inner.stats.lock().unwrap()
        }
    }

    async fn start_video<F>(&self, track: &'static str, open: F) -> Result<(), MediaError>
    where
        F: FnOnce(VideoSink) -> crate::backend::BoxFuture<'static, Result<Stream, MediaError>>,
    {
        let pipe = self.start_video_pipe(track, 30, CAMERA_MAX.1, open).await?;
        self.install(track, pipe)
    }

    async fn start_video_pipe<F>(
        &self,
        track: &'static str,
        fps: u32,
        max_height: u32,
        open: F,
    ) -> Result<VideoPipe, MediaError>
    where
        F: FnOnce(VideoSink) -> crate::backend::BoxFuture<'static, Result<Stream, MediaError>>,
    {
        self.ensure_open()?;
        // The capture only stores its newest frame; the encoder thread paces (V1t3b, M5): a frame
        // that came too soon is not lost, the newest goes out when the next one is due.
        let cell = Arc::new(FrameCell::default());
        let put = cell.clone();
        let capture = open(Arc::new(move |f| put.put(f))).await?;
        let ended = capture.end_signal();
        let keyframe = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&self.inner);
        let (k, s) = (keyframe.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            encode_loop(&weak, track, fps, max_height, &cell, &k, &s, ended.as_ref());
        });
        Ok(VideoPipe {
            _capture: capture,
            keyframe,
            stop,
            thread: Some(thread),
        })
    }

    /// An error once the engine is closed: nothing may be opened on it any more.
    fn ensure_open(&self) -> Result<(), MediaError> {
        if self.inner.over() {
            Err(closed_error())
        } else {
            Ok(())
        }
    }

    fn install(&self, track: &'static str, pipe: VideoPipe) -> Result<(), MediaError> {
        let (old, first) = {
            let mut video = self.inner.video.lock().unwrap();
            // Checked under the lock `close` drains: a pipe that finished opening after the
            // close is dropped here (outside the lock; dropping joins its thread).
            if self.inner.over() {
                drop(video);
                drop(pipe);
                return Err(closed_error());
            }
            let old = video.insert(track, pipe);
            (old, video.len() == 1)
        };
        drop(old);
        // Only the call's first video: a later one (camera switch, share restart) keeps the
        // estimate it has, or a slow link would take a burst at the starting rate each time.
        let started = std::mem::replace(&mut self.inner.rates.lock().unwrap().video_started, true);
        if first && !started {
            self.inner.restart_estimate();
        }
        let mut sig = self.inner.sig.lock().unwrap();
        let before = sig.want.clone();
        if !sig.want.contains(&track) {
            sig.want.push(track);
        }
        // A screen share with system audio offers its second track with it.
        let audio = track == "screen" && self.inner.screen_audio.lock().unwrap().is_some();
        if audio && !sig.want.contains(&"screen_audio") {
            sig.want.push("screen_audio");
        } else if track == "screen" && !audio {
            sig.want.retain(|t| *t != "screen_audio");
        }
        // A camera switch or share restart changes no track: no new offer (which would restart
        // ICE and interrupt the call).
        let changed = sig.want != before;
        drop(sig);
        self.inner.reallocate(None);
        if changed {
            self.inner.emit(EngineEvent::NegotiationNeeded);
        }
        Ok(())
    }

    fn stop_video(&self, track: &'static str) {
        let pipe = self.inner.video.lock().unwrap().remove(track);
        drop(pipe);
        let audio = if track == "screen" {
            *self.inner.screen_apm.lock().unwrap() = None;
            self.inner.screen_audio.lock().unwrap().take()
        } else {
            None
        };
        drop(audio);
        {
            let mut rates = self.inner.rates.lock().unwrap();
            if track == "camera" {
                rates.camera_on = false;
            } else {
                rates.screen_nominal = None;
                rates.screen_audio_on = false;
            }
        }
        self.inner.reallocate(None);
        let mut sig = self.inner.sig.lock().unwrap();
        let before = sig.want.len();
        sig.want
            .retain(|t| *t != track && !(track == "screen" && *t == "screen_audio"));
        let changed = sig.want.len() != before;
        drop(sig);
        if changed {
            self.inner.emit(EngineEvent::NegotiationNeeded);
        }
    }
}

impl Inner {
    /// The call is closed or being left: nothing is opened or sent any more.
    fn over(&self) -> bool {
        self.closed.load(Ordering::SeqCst) || self.hung_up.load(Ordering::SeqCst)
    }

    /// Lets go of the microphone, speakers, camera, screen and the pictures received.
    fn drop_streams(&self) {
        // Take the streams out before dropping them: their threads may want these locks.
        let mic = self.mic.lock().unwrap().take();
        let speakers = self.speakers.lock().unwrap().take();
        let screen_audio = self.screen_audio.lock().unwrap().take();
        let video: Vec<VideoPipe> = self
            .video
            .lock()
            .unwrap()
            .drain()
            .map(|(_, p)| p)
            .collect();
        drop((mic, speakers, screen_audio, video));
        self.receiving.lock().unwrap().video.clear();
    }

    /// The first video track after audio alone: while only audio was sent, the estimate can
    /// fall to about the audio's rate (after any short congestion, and audio never shows more
    /// capacity), and str0m paces all packets at that rate. A video starting there would wait in
    /// the pacer for most of a second, then arrive in a burst (a late first picture and a jump
    /// forward). It starts from the starting estimate instead, as at the start of a call; the
    /// congestion control then follows the video's own feedback.
    fn restart_estimate(&self) {
        let mut rates = self.rates.lock().unwrap();
        if rates.estimate == 0 || rates.estimate >= INITIAL_ESTIMATE {
            return;
        }
        rates.estimate = INITIAL_ESTIMATE;
        drop(rates);
        self.rtc
            .lock()
            .unwrap()
            .bwe()
            .reset(Bitrate::bps(INITIAL_ESTIMATE));
    }

    /// Splits the bandwidth estimate (a new one, or the last) between the tracks running now
    /// and tells str0m what to probe for.
    fn reallocate(&self, estimate: Option<u64>) {
        let audio_max = self.config.audio_bitrate;
        let (minimum, desired, rates) = {
            let mut rates = self.rates.lock().unwrap();
            if let Some(e) = estimate {
                rates.estimate = e;
            }
            rates.camera_on = self.video.lock().unwrap().contains_key("camera");
            rates.allocate(audio_max);
            (rates.minimum(), rates.desired(audio_max), rates.clone())
        };
        self.rtc
            .lock()
            .unwrap()
            .bwe()
            .set_bitrate(Bitrate::bps(minimum.min(desired)), Bitrate::bps(desired));
        let mut st = self.stats.lock().unwrap();
        st.estimate = rates.estimate;
        st.video_layers = u32::try_from(rates.camera.iter().flatten().count()).unwrap_or(0);
        st.video_bitrate = u64::from(rates.screen)
            + rates
                .camera
                .iter()
                .flatten()
                .map(|&r| u64::from(r))
                .sum::<u64>();
    }

    /// The camera's picture is `width` x `height`: only the layers it has are budgeted.
    fn note_camera_size(&self, width: u32, height: u32) {
        let layers = camera_layer_count(width, height);
        let changed = {
            let mut rates = self.rates.lock().unwrap();
            std::mem::replace(&mut rates.camera_layers, layers) != layers
        };
        if changed {
            self.reallocate(None);
        }
    }

    fn emit(&self, e: EngineEvent) {
        let _ = self.events.send(e);
    }

    fn set_state(&self, s: MediaState) {
        let mut state = self.state.lock().unwrap();
        if *state != s && *state != MediaState::Closed {
            *state = s;
            drop(state);
            self.emit(EngineEvent::State(s));
        }
    }

    fn send_mid(&self, track: &str) -> Option<Mid> {
        self.sig
            .lock()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.track == track)
            .map(|t| t.mid)
    }

    /// Encrypts and writes one frame; false when nothing was written.
    fn send_frame(
        &self,
        mid: Mid,
        rid: Option<&str>,
        codec: Codec,
        time: MediaTime,
        frame: &[u8],
        audio_level: Option<i8>,
    ) -> bool {
        let sf = match codec {
            Codec::Opus => sframe::Codec::Opus,
            _ => sframe::Codec::Vp8,
        };
        let Ok(data) = self.sender.lock().unwrap().encrypt_frame(sf, frame) else {
            self.stats.lock().unwrap().dropped_no_key += 1;
            return false;
        };
        let mut rtc = self.rtc.lock().unwrap();
        let Some(pt) = rtc
            .codec_config()
            .find(|p| p.spec().codec == codec)
            .map(str0m::format::PayloadParams::pt)
        else {
            return false;
        };
        let Some(mut writer) = rtc.writer(mid) else {
            return false;
        };
        if let Some(rid) = rid {
            writer = writer.rid(Rid::from(rid));
        }
        if let Some(dbov) = audio_level {
            // ssrc-audio-level (RFC 6464): the host's speaking detection (§2.6) reads it.
            writer = writer.audio_level(dbov, dbov > -50);
        }
        let ok = writer.write(pt, Instant::now(), time, data).is_ok();
        drop(rtc);
        self.wake.notify_one();
        ok
    }

    /// Opens a microphone stream; its id is what `mic_active` names once it may send.
    fn open_mic(this: &Arc<Self>) -> Result<(Stream, u64), MediaError> {
        let weak = Arc::downgrade(this);
        let enc: Box<dyn AudioEncoder> =
            this.config.codecs.opus_encoder(this.config.audio_bitrate)?;
        // The encoder, 20 ms being filled, the level meter.
        let rate = this.config.audio_bitrate;
        let state = Mutex::new((enc, Vec::<i16>::new(), (Vec::<i16>::new(), 0u32), rate));
        // Only the newest stream sends once it is open, so a switch never has two on the mid.
        let id = this.mic_ids.fetch_add(1, Ordering::SeqCst) + 1;
        let device = this.devices.lock().unwrap().0.clone();
        this.config
            .audio
            .open_input(
                device.as_deref(),
                // The backend's callback only hands the frame over; this runs on a worker.
                offload_capture(move |mut frame| {
                    let Some(inner) = weak.upgrade() else { return };
                    if inner.over() {
                        return;
                    }
                    let active = inner.mic_active.load(Ordering::SeqCst);
                    if active != id && active != 0 {
                        return;
                    }
                    inner
                        .apm
                        .lock()
                        .unwrap()
                        .process_capture(&mut frame.samples);
                    let mut guard = state.lock().unwrap();
                    let (enc, acc, meter, rate) = &mut *guard;
                    let want = inner.rates.lock().unwrap().audio;
                    if want != *rate && enc.set_bitrate(want).is_ok() {
                        *rate = want;
                    }
                    meter.0.extend_from_slice(&frame.samples);
                    meter.1 += 1;
                    if meter.1 == 10 {
                        inner.emit(EngineEvent::Level {
                            connection_id: None,
                            level: level(&meter.0),
                        });
                        *meter = (Vec::new(), 0);
                    }
                    if inner.muted.load(Ordering::SeqCst) {
                        // Nothing is sent, but the RTP clock goes on with the capture, as in a
                        // browser: receivers see a pause, not a later start of the same audio.
                        acc.clear();
                        inner
                            .mic_clock
                            .fetch_add(frame.samples.len() as u64, Ordering::SeqCst);
                        return;
                    }
                    acc.extend_from_slice(&frame.samples);
                    if acc.len() < FRAME_SAMPLES * 2 {
                        return;
                    }
                    let pcm = std::mem::take(acc);
                    let at = inner
                        .mic_clock
                        .fetch_add(pcm.len() as u64, Ordering::SeqCst);
                    let time = MediaTime::new(at, Frequency::FORTY_EIGHT_KHZ);
                    let Some(mid) = inner.send_mid("audio") else {
                        return;
                    };
                    let Ok(packet) = enc.encode(&pcm) else { return };
                    drop(guard);
                    let dbov = dbov(&pcm);
                    if inner.send_frame(mid, None, Codec::Opus, time, &packet, Some(dbov)) {
                        inner.stats.lock().unwrap().audio_sent += 1;
                    }
                }),
            )
            .map(|stream| (stream, id))
    }

    /// Captures the system audio of a screen share and sends it as the `screen_audio` track
    /// (mono Opus at up to [`SCREEN_AUDIO_RATE`]; it is not muted with the microphone).
    ///
    /// The capture stays silent, and its echo canceller unused, until the share is installed
    /// (`ScreenAudio::live`): a share that is still running keeps both while a second picker is
    /// open or cancelled.
    fn open_screen_audio(
        this: &Arc<Self>,
        backend: &dyn ScreenBackend,
    ) -> Result<ScreenAudio, MediaError> {
        let weak = Arc::downgrade(this);
        let enc: Box<dyn AudioEncoder> = this.config.codecs.opus_encoder(SCREEN_AUDIO_RATE)?;
        // The monitor of the output carries the call as well as the shared sound: cancel what
        // the speakers play (as heard on the monitor, delayed), so the others do not hear
        // themselves. Whatever the user's microphone settings, this is echo cancellation only.
        let apm = Apm::new(AudioProcessing {
            echo_cancel: true,
            noise_suppress: false,
            gain_control: false,
        });
        let state = Mutex::new((enc, Vec::<i16>::new(), SCREEN_AUDIO_RATE));
        let live = Arc::new(AtomicBool::new(false));
        let on = live.clone();
        let stream = backend.open_audio(Arc::new(move |frame| {
            let Some(inner) = weak.upgrade() else { return };
            if inner.over() || !on.load(Ordering::SeqCst) {
                return;
            }
            let mut frame = frame;
            if let Some(apm) = inner.screen_apm.lock().unwrap().as_mut() {
                apm.process_capture(&mut frame.samples);
            }
            let mut guard = state.lock().unwrap();
            let (enc, acc, rate) = &mut *guard;
            let want = inner.rates.lock().unwrap().screen_audio;
            if want >= MIN_SCREEN_AUDIO && want != *rate && enc.set_bitrate(want).is_ok() {
                *rate = want;
            }
            acc.extend_from_slice(&frame.samples);
            if acc.len() < FRAME_SAMPLES * 2 {
                return;
            }
            let pcm = std::mem::take(acc);
            // The clock lives as long as the engine, like the microphone's: a second share on the
            // same track continues in RTP time.
            let at = inner
                .screen_clock
                .fetch_add(pcm.len() as u64, Ordering::SeqCst);
            let time = MediaTime::new(at, Frequency::FORTY_EIGHT_KHZ);
            let Some(mid) = inner.send_mid("screen_audio") else {
                return;
            };
            let Ok(packet) = enc.encode(&pcm) else { return };
            drop(guard);
            if inner.send_frame(mid, None, Codec::Opus, time, &packet, None) {
                inner.stats.lock().unwrap().screen_audio_sent += 1;
            }
        }))?;
        Ok(ScreenAudio { stream, apm, live })
    }

    fn open_speakers(this: &Arc<Self>) -> Result<Stream, MediaError> {
        let weak = Arc::downgrade(this);
        let device = this.devices.lock().unwrap().1.clone();
        this.config.audio.open_output(
            device.as_deref(),
            // Rendered ahead by a worker, a device period plus one frame (10 ms) deep: the
            // device's callback takes no lock and allocates nothing.
            render_ahead(
                move |buf: &mut [i16]| {
                    let Some(inner) = weak.upgrade() else {
                        buf.fill(0);
                        return;
                    };
                    inner.playout.pull(buf);
                    if inner.deafened.load(Ordering::SeqCst) {
                        buf.fill(0);
                    }
                    inner.apm.lock().unwrap().process_render(buf);
                    if let Some(apm) = inner.screen_apm.lock().unwrap().as_mut() {
                        apm.process_render(buf);
                    }
                },
                2,
            ),
        )
    }

    /// The sender of a received mid; asks core's track map when it is new.
    fn track_of(&self, mid: Mid) -> Option<TrackInfo> {
        if let Some(t) = self.receiving.lock().unwrap().known.get(&mid) {
            return Some(t.clone());
        }
        // Core's lookup takes core's session lock, which core holds while it closes the engine:
        // ask without holding any lock of ours.
        let tracks = (self.tracks)();
        let mut r = self.receiving.lock().unwrap();
        for t in tracks {
            r.known.insert(Mid::from(t.mid.as_str()), t);
        }
        r.known.get(&mid).cloned()
    }

    /// A received frame, after the frames that waited for keys (they are older).
    fn receive(self: &Arc<Self>, data: MediaData) {
        self.replay_held();
        self.receive_one(data);
    }

    /// Handles the frames [`set_media_keys`](PeerMedia::set_media_keys) released.
    fn replay_held(self: &Arc<Self>) {
        let held = std::mem::take(&mut *self.replay.lock().unwrap());
        for data in held {
            self.receive_one(data);
        }
    }

    /// A received frame: decrypt, then decode (audio here, video on the mid's thread).
    fn receive_one(self: &Arc<Self>, data: MediaData) {
        // Firefox sends empty frames for a disabled (muted) microphone: nothing to decrypt.
        if data.data.is_empty() {
            return;
        }
        let Some(track) = self.track_of(data.mid) else {
            return;
        };
        let video = track.track == "camera" || track.track == "screen";
        let source = TrackSource {
            connection_id: track.source.clone(),
            fid: track.fid.clone(),
            session_id: track.session_id.clone(),
        };
        let codec = if video {
            sframe::Codec::Vp8
        } else {
            sframe::Codec::Opus
        };
        let now = now_ms();
        let mut rx = self.receiver.lock().unwrap();
        {
            // Keys arrived (and released held frames) while this frame waited for the lock:
            // the older held frames go first, this one after them.
            let mut queue = self.replay.lock().unwrap();
            if !queue.is_empty() {
                queue.push(data);
                drop(queue);
                drop(rx);
                self.replay_held();
                return;
            }
        }
        let clear = match rx.0.decrypt_frame(codec, &data.data, &source, now) {
            Ok(c) => c,
            Err(sframe::Error::FutureEpoch) => {
                if video {
                    note_held(&mut rx.3, data.mid, now);
                }
                rx.1.push(Held { data }, now);
                let ask = now.saturating_sub(rx.2) >= FUTURE_HOLD_MS;
                if ask {
                    rx.2 = now;
                }
                drop(rx);
                if ask {
                    self.emit(EngineEvent::CatchUp);
                }
                return;
            }
            Err(e) => {
                drop(rx);
                if video {
                    self.video_gap(data.mid);
                }
                let mismatch = matches!(e, sframe::Error::SourceMismatch);
                {
                    let mut st = self.stats.lock().unwrap();
                    st.decrypt_failed += 1;
                    st.source_mismatch += u64::from(mismatch);
                }
                if mismatch {
                    self.mismatching
                        .lock()
                        .unwrap()
                        .insert((track.source.clone(), track.track.clone()));
                    self.emit(EngineEvent::Verification {
                        connection_id: track.source,
                        track: track.track,
                        verified: false,
                    });
                }
                return;
            }
        };
        drop(rx);
        self.stats.lock().unwrap().decrypted += 1;
        if self
            .mismatching
            .lock()
            .unwrap()
            .remove(&(track.source.clone(), track.track.clone()))
        {
            self.emit(EngineEvent::Verification {
                connection_id: track.source.clone(),
                track: track.track.clone(),
                verified: true,
            });
        }
        if video {
            self.receive_video(&data, &track, clear);
        } else {
            self.receive_audio(&data, &track, &clear);
        }
    }

    fn receive_audio(&self, data: &MediaData, track: &TrackInfo, packet: &[u8]) {
        let mut r = self.receiving.lock().unwrap();
        if r.stopped.contains(&data.mid) {
            return;
        }
        if let Entry::Vacant(v) = r.audio.entry(data.mid) {
            let Ok(dec) = self.config.codecs.opus_decoder() else {
                return;
            };
            v.insert(dec);
        }
        let head = **data.seq_range.start();
        let tail = **data.seq_range.end();
        let lost = match r.audio_seq.insert(data.mid, tail) {
            Some(prev) if head > prev + 1 => head - prev - 1,
            _ if !data.contiguous => 1,
            _ => 0,
        };
        let dec = r.audio.get_mut(&data.mid).expect("inserted above");
        let Ok(pcm) = decode_after_loss(&mut **dec, packet, lost) else {
            return;
        };
        let meter = r.levels.entry(track.source.clone()).or_default();
        meter.0.extend_from_slice(&pcm);
        meter.1 += 1;
        let report = (meter.1 >= 5).then(|| {
            let l = level(&meter.0);
            *meter = (Vec::new(), 0);
            l
        });
        drop(r);
        #[allow(clippy::cast_precision_loss)]
        let rtp_ms = data.time.as_seconds() * 1000.0;
        self.playout
            .push(&track.source, &track.track, &pcm, Some(rtp_ms));
        {
            let mut st = self.stats.lock().unwrap();
            st.audio_decoded += 1;
            st.screen_audio_decoded += u64::from(track.track == "screen_audio");
        }
        if let Some(level) = report {
            self.emit(EngineEvent::Level {
                connection_id: Some(track.source.clone()),
                level,
            });
        }
    }

    fn receive_video(self: &Arc<Self>, data: &MediaData, track: &TrackInfo, frame: Vec<u8>) {
        let mut r = self.receiving.lock().unwrap();
        if r.stopped.contains(&data.mid) {
            return;
        }
        // A mid that now belongs to another sender or track gets a decoder of its own: frames
        // are attributed to whoever the host names, never to the first owner.
        let owner = format!("{}/{}", track.source, track.track);
        if r.video.get(&data.mid).is_some_and(|e| e.3 != owner) {
            r.video.remove(&data.mid);
        }
        if let Entry::Vacant(v) = r.video.entry(data.mid) {
            let Ok(dec) = self.config.codecs.vp8_decoder() else {
                return;
            };
            let (tx, rx) = std_mpsc::sync_channel::<(Vec<u8>, bool)>(30);
            let weak = Arc::downgrade(self);
            let (mid, source, name) = (data.mid, track.source.clone(), track.track.clone());
            std::thread::spawn(move || decode_loop(&weak, mid, &source, &name, dec, &rx));
            // A host sends one layer per mid; a peer (tests) may send several: keep the first.
            v.insert((tx, data.rid, false, owner));
        }
        let (tx, rid, lost, _) = r.video.get_mut(&data.mid).expect("inserted");
        if *rid != data.rid {
            return;
        }
        // A frame lost before this one (or one the decoder cannot keep up with): the frames
        // after it refer to it, so the decoder skips to the next keyframe.
        queue_video(tx, lost, data.contiguous, frame);
    }

    /// A received video frame of `mid` was lost before the decoder (it failed to decrypt).
    fn video_gap(&self, mid: Mid) {
        if let Some((_, _, lost, _)) = self.receiving.lock().unwrap().video.get_mut(&mid) {
            *lost = true;
        }
    }

    fn request_keyframe(&self, mid: Mid) {
        let mut rtc = self.rtc.lock().unwrap();
        if let Some(mut w) = rtc.writer(mid)
            && w.request_keyframe(None, KeyframeRequestKind::Pli).is_ok()
        {
            self.stats.lock().unwrap().keyframe_requests_sent += 1;
        }
        drop(rtc);
        self.wake.notify_one();
    }

    fn keyframe_wanted(&self, mid: Mid, rid: Option<Rid>) {
        self.stats.lock().unwrap().keyframe_requests_received += 1;
        let track = self
            .sig
            .lock()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.mid == mid)
            .map(|t| t.track);
        let Some(track) = track else { return };
        if let Some(pipe) = self.video.lock().unwrap().get(track) {
            pipe.keyframe
                .lock()
                .unwrap()
                .push(rid.map(|r| r.to_string()));
        }
    }

    /// Drains the `Rtc`'s output: sends packets, handles events. Returns when it next wants a
    /// timeout.
    fn poll(self: &Arc<Self>) -> Instant {
        let mut events = Vec::new();
        let next = {
            let mut rtc = self.rtc.lock().unwrap();
            let mut net = self.net.lock().unwrap();
            let now = Instant::now();
            loop {
                match rtc.poll_output() {
                    Ok(Output::Timeout(t)) => break net.next_timeout().map_or(t, |n| n.min(t)),
                    Ok(Output::Transmit(t)) => {
                        net.transmit(t.proto, t.source, t.destination, &t.contents, now);
                    }
                    Ok(Output::Event(e)) => events.push(e),
                    Err(e) => {
                        tracing::warn!("rtc failed: {e}");
                        break Instant::now() + Duration::from_millis(50);
                    }
                }
            }
        };
        self.replay_held();
        for e in events {
            match e {
                Event::Connected => self.set_state(MediaState::Connected),
                Event::IceConnectionStateChange(s) => match s {
                    IceConnectionState::Checking if self.negotiated.load(Ordering::SeqCst) => {
                        self.set_state(MediaState::Connecting);
                    }
                    IceConnectionState::Disconnected => {
                        self.set_state(MediaState::Disconnected);
                    }
                    _ => {}
                },
                Event::MediaData(d) => self.receive(d),
                Event::KeyframeRequest(r) => self.keyframe_wanted(r.mid, r.rid),
                Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                    self.reallocate(Some(estimate.as_u64()));
                }
                _ => {}
            }
        }
        next
    }
}

/// The driver: network input, timeouts, wake-ups; ends when the engine is closed or dropped.
async fn drive(weak: Weak<Inner>, mut net_rx: mpsc::Receiver<NetIn>) {
    loop {
        let Some(inner) = weak.upgrade() else { return };
        if inner.closed.load(Ordering::SeqCst) {
            return;
        }
        if let Some(servers) = inner.ice_servers.lock().unwrap().take() {
            inner
                .net
                .lock()
                .unwrap()
                .set_servers(servers, Instant::now());
        }
        let next = inner.poll();
        let wait = tokio::time::Instant::from_std(next);
        let input = tokio::select! {
            m = net_rx.recv() => match m {
                Some(m) => Some(m),
                None => return,
            },
            () = tokio::time::sleep_until(wait) => None,
            () = inner.wake.notified() => continue,
        };
        let now = Instant::now();
        let (packets, candidates, invalidated) = {
            let mut network = inner.net.lock().unwrap();
            let packets = if let Some(m) = input {
                network.input(m, now)
            } else {
                network.timeout(now);
                Vec::new()
            };
            (
                packets,
                network.take_candidates(),
                network.take_invalidated(),
            )
        };
        let mut rtc = inner.rtc.lock().unwrap();
        for c in candidates {
            rtc.add_local_candidate(c);
        }
        // An allocation that ended: its candidate leaves ICE. The SFU is ICE-lite, so this side
        // is always the controlling one (the first offerer is, and so is the answerer of a lite
        // peer's offer) and nominates a new pair itself.
        for c in &invalidated {
            rtc.direct_api().invalidate_candidate(c);
        }
        if packets.is_empty() {
            let _ = rtc.handle_input(Input::Timeout(now));
        }
        for p in packets {
            if let Ok(r) = Receive::new(p.proto, p.source, p.destination, &p.data) {
                let _ = rtc.handle_input(Input::Receive(now, r));
            }
        }
    }
}

/// A simulcast layer's encoder and the size it was made for.
type LayerEncoder = Option<(u32, u32, Box<dyn VideoEncoder>, u32)>;

/// The encoder thread of a camera or screen: scale, encode each layer, encrypt, write.
/// The preview of the own video: how often, and the largest height.
const PREVIEW_EVERY: Duration = Duration::from_millis(66);
const PREVIEW_HEIGHT: u32 = 360;
/// A capture that stands still (a screen that does not change sends no frames): the last
/// picture is sent again this often, so receivers and the SFU see the track alive, and at once
/// when a keyframe is asked for (a receiver that missed the start).
const REPEAT_STILL: Duration = Duration::from_millis(500);

/// One video track's encoders and what they last sent.
struct Layers {
    track: &'static str,
    fps: u32,
    /// Per layer: its rid and how much it is scaled down.
    scales: Vec<(Option<&'static str>, u32)>,
    encoders: Vec<LayerEncoder>,
    sent_on: Vec<Option<Mid>>,
    start: Instant,
}

impl Layers {
    fn new(track: &'static str, fps: u32, start: Instant) -> Self {
        let layers: Vec<(Option<&str>, u32)> = if track == "camera" {
            CAMERA_LAYERS
                .iter()
                .map(|&(rid, f, _)| (Some(rid), f))
                .collect()
        } else {
            vec![(None, 1)]
        };
        Self {
            track,
            fps,
            encoders: layers.iter().map(|_| None).collect(),
            sent_on: layers.iter().map(|_| None).collect(),
            scales: layers,
            start,
        }
    }

    /// Encodes `frame` on every layer the link carries now and writes it on `mid`.
    fn send(&mut self, inner: &Inner, mid: Mid, frame: &VideoFrame, wanted: &[Option<String>]) {
        #[allow(clippy::cast_possible_truncation)]
        let time = MediaTime::new(
            (self.start.elapsed().as_micros() * 9 / 100) as u64,
            Frequency::NINETY_KHZ,
        );
        let rates = inner.rates.lock().unwrap().clone();
        for (i, &(rid, factor)) in self.scales.iter().enumerate() {
            let bitrate = if self.track == "camera" {
                rates.camera[i]
            } else {
                Some(rates.screen.max(MIN_SCREEN))
            };
            // A layer the link cannot carry now: not sent; it restarts with a keyframe.
            let Some(bitrate) = bitrate else {
                self.encoders[i] = None;
                continue;
            };
            let factor = if self.track == "camera" {
                let Some(f) = camera_factor(i, frame.width, frame.height) else {
                    self.encoders[i] = None;
                    continue;
                };
                f
            } else {
                factor
            };
            let scaled = frame.downscale(factor);
            if scaled.width < 16 || scaled.height < 16 {
                continue;
            }
            let fresh = !matches!(&self.encoders[i], Some((w, h, _, _)) if (*w, *h) == (scaled.width, scaled.height));
            if fresh {
                match inner.config.codecs.vp8_encoder(
                    scaled.width,
                    scaled.height,
                    self.fps,
                    bitrate,
                ) {
                    Ok(e) => self.encoders[i] = Some((scaled.width, scaled.height, e, bitrate)),
                    Err(e) => {
                        tracing::warn!("vp8 encoder: {e}");
                        continue;
                    }
                }
            }
            let key = fresh
                || self.sent_on[i] != Some(mid)
                || wanted.iter().any(|w| w.is_none() || w.as_deref() == rid);
            let (_, _, enc, rate) = self.encoders[i].as_mut().expect("made");
            // Small changes are not worth a reconfiguration.
            if bitrate.abs_diff(*rate) > *rate / 10 {
                match enc.set_bitrate(bitrate) {
                    Ok(()) => *rate = bitrate,
                    Err(e) => tracing::warn!("vp8 bit rate: {e}"),
                }
            }
            let Ok(out) = enc.encode(&scaled, key) else {
                continue;
            };
            for e in out {
                if inner.send_frame(mid, rid, Codec::Vp8, time, &e.data, None) {
                    self.sent_on[i] = Some(mid);
                    let mut st = inner.stats.lock().unwrap();
                    st.video_sent += 1;
                    st.keyframes_sent += u64::from(e.keyframe);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_loop(
    weak: &Weak<Inner>,
    track: &'static str,
    fps: u32,
    max_height: u32,
    cell: &FrameCell,
    keyframe: &Mutex<Vec<Option<String>>>,
    stop: &AtomicBool,
    ended: Option<&crate::backend::EndSignal>,
) {
    let Some(epoch) = weak.upgrade().map(|i| i.epoch) else {
        return;
    };
    let mut layers = Layers::new(track, fps, epoch);
    let max_width = if track == "camera" {
        CAMERA_MAX.0
    } else {
        SCREEN_MAX.0
    };
    let mut previewed: Option<Instant> = None;
    // The last picture (scaled to fit) and when it was last sent.
    let mut last: Option<(VideoFrame, Instant)> = None;
    let mut pace = FrameLimiter::new(fps);
    while !stop.load(Ordering::SeqCst) {
        let captured = cell.take(&mut pace, Duration::from_millis(50));
        let Some(inner) = weak.upgrade() else { return };
        if inner.over() {
            return;
        }
        if let Some(reason) = ended.and_then(|e| e.lock().unwrap().clone()) {
            inner.emit(EngineEvent::CaptureEnded {
                track: track.to_owned(),
                reason,
            });
            return;
        }
        let frame = match captured {
            Some(frame) => {
                if previewed.is_none_or(|t| t.elapsed() >= PREVIEW_EVERY) {
                    previewed = Some(Instant::now());
                    inner.emit(EngineEvent::Preview {
                        track: track.to_owned(),
                        frame: Arc::new(fit(&frame, u32::MAX, PREVIEW_HEIGHT)),
                    });
                }
                fit(&frame, max_width, max_height)
            }
            // Nothing new: the last picture again when it is due or a keyframe is wanted.
            None => match last.take() {
                Some((frame, at))
                    if at.elapsed() >= REPEAT_STILL || !keyframe.lock().unwrap().is_empty() =>
                {
                    frame
                }
                other => {
                    last = other;
                    continue;
                }
            },
        };
        if track == "camera" {
            inner.note_camera_size(frame.width, frame.height);
        }
        let Some(mid) = inner.send_mid(track) else {
            last = Some((frame, Instant::now()));
            continue;
        };
        let wanted = std::mem::take(&mut *keyframe.lock().unwrap());
        layers.send(&inner, mid, &frame, &wanted);
        last = Some((frame, Instant::now()));
    }
}

/// Scales a frame down (keeping its proportions and even sizes) to fit `max_width` x
/// `max_height`.
fn fit(frame: &VideoFrame, max_width: u32, max_height: u32) -> VideoFrame {
    if frame.height <= max_height && frame.width <= max_width {
        return frame.clone();
    }
    let (w, h) = (u64::from(frame.width), u64::from(frame.height));
    let (mw, mh) = (u64::from(max_width), u64::from(max_height));
    // The tighter of the two limits decides.
    let (nw, nh) = if w * mh > h * mw {
        (mw, (h * mw / w).max(2))
    } else {
        ((w * mh / h).max(2), mh)
    };
    #[allow(clippy::cast_possible_truncation)]
    frame.resize((nw & !1) as u32, (nh & !1) as u32)
}

/// How often a receiver that waits for a keyframe asks again (the SFU forwards at most one
/// request per layer per second; a request can be lost).
const KEYFRAME_ASK_EVERY: Duration = Duration::from_millis(300);

/// Whether a (decrypted) VP8 frame is a keyframe: the inverse key frame bit of its frame tag
/// (RFC 6386 §9.1) is clear.
fn is_vp8_keyframe(frame: &[u8]) -> bool {
    frame.first().is_some_and(|tag| tag & 0x01 == 0)
}

/// The decoder thread of a received video mid. It decodes only from a keyframe on: at the
/// start, and after a frame was lost (`gap`) or refused, the frames up to the next keyframe are
/// skipped (they would decode to garbage) and a keyframe is asked for; the last good picture
/// stays shown meanwhile.
fn decode_loop(
    weak: &Weak<Inner>,
    mid: Mid,
    source: &str,
    track: &str,
    mut dec: Box<dyn crate::codec::VideoDecoder>,
    rx: &std_mpsc::Receiver<(Vec<u8>, bool)>,
) {
    let mut waiting = true;
    let mut asked: Option<Instant> = None;
    while let Ok((data, lost)) = rx.recv() {
        let Some(inner) = weak.upgrade() else { return };
        if inner.over() {
            return;
        }
        if lost {
            waiting = true;
        }
        if waiting && is_vp8_keyframe(&data) {
            waiting = false;
        }
        let pictures = if waiting {
            inner.stats.lock().unwrap().video_skipped += 1;
            None
        } else if let Ok(p) = dec.decode(&data) {
            Some(p)
        } else {
            inner.stats.lock().unwrap().video_decode_failed += 1;
            waiting = true;
            None
        };
        let Some(pictures) = pictures else {
            if asked.is_none_or(|t| t.elapsed() >= KEYFRAME_ASK_EVERY) {
                asked = Some(Instant::now());
                inner.request_keyframe(mid);
            }
            continue;
        };
        for p in pictures {
            inner.stats.lock().unwrap().video_decoded += 1;
            inner.emit(EngineEvent::Video {
                connection_id: source.to_owned(),
                track: track.to_owned(),
                frame: Arc::new(p),
            });
        }
    }
}

/// Hands a received video frame to its decoder. The frame is passed on even when frames before
/// it are missing: it may be the keyframe that answers a request after a loss (a browser's
/// keyframe can look non-contiguous), and the decoder skips the deltas after a gap by itself.
///
/// A loss before the frame travels with it (`lost`, a flag of the mid: set by a frame that failed
/// to decrypt or expired held, by one dropped here because the decoder is behind, or by the
/// network), so the decoder never decodes the frame after a loss and never marks a later, good
/// one. It is cleared only once a frame has taken it into the queue: the decoder may be many
/// frames behind, and a keyframe still waiting in the queue must not wipe the mark.
fn queue_video(
    tx: &std_mpsc::SyncSender<(Vec<u8>, bool)>,
    lost: &mut bool,
    contiguous: bool,
    frame: Vec<u8>,
) {
    let mark = *lost || !contiguous;
    // A frame that did not fit is lost itself, with whatever it carried.
    *lost = tx.try_send((frame, mark)).is_err();
}

/// Notes that a video frame of `mid` is held for keys (only the first time counts: the oldest
/// decides when a gap is certain).
fn note_held(held: &mut HashMap<Mid, u64>, mid: Mid, now: u64) {
    held.entry(mid).or_insert(now);
}

/// The mids whose held frames waited too long for their keys: they are dropped now, so the video
/// of these mids (and only these) skips to the next keyframe. Forgets all held mids.
fn take_expired(held: &mut HashMap<Mid, u64>, now: u64) -> Vec<Mid> {
    held.drain()
        .filter(|(_, at)| now.saturating_sub(*at) > sframe::FUTURE_BUFFER_MS)
        .map(|(mid, _)| mid)
        .collect()
}

/// The level of `pcm` in -dBov (0 loudest, -127 silence), as RFC 6464 carries it.
fn dbov(pcm: &[i16]) -> i8 {
    let rms = f64::from(level(pcm));
    if rms <= 0.0 {
        return -127;
    }
    #[allow(clippy::cast_possible_truncation)]
    let db = (20.0 * rms.log10()).clamp(-127.0, 0.0) as i8;
    db
}

fn closed_error() -> MediaError {
    MediaError::Failed("the call has ended".to_owned())
}

fn ready<T: Send + 'static>(v: T) -> CoreFuture<'static, T> {
    Box::pin(std::future::ready(v))
}

impl PeerMedia for MediaEngine {
    fn stop_sending(&self) {
        // Set before the streams are taken out, so that none that is opening now stays.
        self.inner.hung_up.store(true, Ordering::SeqCst);
        self.inner.drop_streams();
    }

    fn create_offer(&self, ice_restart: bool) -> CoreFuture<'_, ChatResult<LocalOffer>> {
        let inner = &self.inner;
        let mut sig = inner.sig.lock().unwrap();
        let mut rtc = inner.rtc.lock().unwrap();
        let mut api = rtc.sdp_api();
        sig.pending = None;
        sig.pending_tracks.clear();
        sig.pending_stopped.clear();
        let want = sig.want.clone();
        let conn = inner.conn.clone();
        let mut added = Vec::new();
        for &track in &want {
            if sig.tracks.iter().any(|t| t.track == track) {
                continue;
            }
            if let Some(i) = sig.inactive.iter().position(|t| t.track == track) {
                let t = sig.inactive[i];
                api.set_direction(t.mid, Direction::SendOnly);
                added.push(t);
                continue;
            }
            let (kind, simulcast) = match track {
                "audio" | "screen_audio" => (MediaKind::Audio, None),
                "camera" => {
                    let mut s = Simulcast::new();
                    for (rid, _, _) in CAMERA_LAYERS {
                        s.add_send_layer(SimulcastLayer::new(rid));
                    }
                    (MediaKind::Video, Some(s))
                }
                _ => (MediaKind::Video, None),
            };
            let mid = api.add_media(
                kind,
                Direction::SendOnly,
                Some(conn.clone()),
                Some(track.to_owned()),
                simulcast,
            );
            added.push(SendTrack { mid, track });
        }
        // Tracks no longer wanted go inactive.
        let stopped: Vec<SendTrack> = sig
            .tracks
            .iter()
            .filter(|t| !want.contains(&t.track))
            .copied()
            .collect();
        for t in &stopped {
            api.set_direction(t.mid, Direction::Inactive);
        }
        if ice_restart || !api.has_changes() {
            // An ICE restart keeps the candidates; it also forces an offer without changes.
            api.ice_restart(true);
        }
        let Some((offer, pending)) = api.apply() else {
            return ready(Err(ChatError::Protocol("nothing to offer".into())));
        };
        drop(rtc);
        let tracks = sig
            .tracks
            .iter()
            .filter(|t| !stopped.contains(t))
            .chain(added.iter())
            .map(|t| LocalTrack {
                mid: t.mid.to_string(),
                track: t.track.to_owned(),
            })
            .collect();
        sig.pending = Some(pending);
        sig.pending_tracks = added;
        sig.pending_stopped = stopped;
        drop(sig);
        inner.wake.notify_one();
        ready(Ok(LocalOffer {
            sdp: offer.to_sdp_string(),
            tracks,
        }))
    }

    fn accept_offer(&self, sdp: String) -> CoreFuture<'_, ChatResult<String>> {
        let inner = &self.inner;
        let r = (|| {
            let offer = SdpOffer::from_sdp_string(&sdp).map_err(protocol)?;
            // Asked before any lock is taken (see `track_of`).
            let tracks = (inner.tracks)();
            let mut sig = inner.sig.lock().unwrap();
            sig.pending = None;
            sig.pending_tracks.clear();
            sig.pending_stopped.clear();
            let mut rtc = inner.rtc.lock().unwrap();
            let answer = rtc.sdp_api().accept_offer(offer).map_err(protocol)?;
            sig.tracks.retain(|t| rtc.media(t.mid).is_some());
            // Receive mids the host stopped: free their decoders and buffers; senders that left
            // lose their level meter and "not verified" mark.
            let live: HashSet<String> = tracks
                .into_iter()
                .filter(|t| receives(&rtc, Mid::from(t.mid.as_str())))
                .map(|t| t.source)
                .collect();
            inner
                .receiving
                .lock()
                .unwrap()
                .prune(|mid| receives(&rtc, mid), &live);
            inner
                .mismatching
                .lock()
                .unwrap()
                .retain(|(source, _)| live.contains(source));
            inner.playout.drop_idle(Instant::now());
            inner.negotiated.store(true, Ordering::SeqCst);
            Ok(answer.to_sdp_string())
        })();
        // New receive mids: forget the old map, ask core again on the next frame.
        inner.receiving.lock().unwrap().known.clear();
        inner.wake.notify_one();
        ready(r)
    }

    fn accept_answer(&self, sdp: String) -> CoreFuture<'_, ChatResult<()>> {
        let inner = &self.inner;
        let r = (|| {
            let answer = SdpAnswer::from_sdp_string(&sdp).map_err(protocol)?;
            let mut sig = inner.sig.lock().unwrap();
            let pending = sig
                .pending
                .take()
                .ok_or_else(|| ChatError::Protocol("no offer outstanding".into()))?;
            inner
                .rtc
                .lock()
                .unwrap()
                .sdp_api()
                .accept_answer(pending, answer)
                .map_err(protocol)?;
            let added = std::mem::take(&mut sig.pending_tracks);
            sig.inactive.retain(|t| !added.contains(t));
            // What the offer turned inactive, not what is wanted now: a camera that was stopped
            // and started again before the answer must be turned back on by the next offer.
            let stopped_now = std::mem::take(&mut sig.pending_stopped);
            let (stopped, keep): (Vec<SendTrack>, Vec<SendTrack>) =
                sig.tracks.iter().partition(|t| stopped_now.contains(t));
            sig.tracks = keep;
            sig.tracks.extend(added);
            sig.inactive.extend(stopped);
            inner.negotiated.store(true, Ordering::SeqCst);
            Ok(())
        })();
        inner.wake.notify_one();
        ready(r)
    }

    fn rollback(&self) -> CoreFuture<'_, ChatResult<()>> {
        // str0m applies an offer's changes only with its answer: dropping it rolls back.
        let mut sig = self.inner.sig.lock().unwrap();
        sig.pending = None;
        sig.pending_tracks.clear();
        sig.pending_stopped.clear();
        ready(Ok(()))
    }

    fn add_candidate(
        &self,
        candidate: Option<String>,
        _sdp_mid: Option<String>,
    ) -> CoreFuture<'_, ChatResult<()>> {
        let Some(c) = candidate else {
            return ready(Ok(()));
        };
        let line = c.strip_prefix("a=").unwrap_or(&c);
        let r = Candidate::from_sdp_string(line)
            .map(|c| {
                self.inner.rtc.lock().unwrap().add_remote_candidate(c);
                self.inner.wake.notify_one();
            })
            .map_err(protocol);
        ready(r)
    }

    fn state(&self) -> MediaState {
        *self.inner.state.lock().unwrap()
    }

    fn set_ice_servers(&self, servers: Vec<IceServer>) {
        // The driver gathers: STUN binding, TURN allocations; their candidates join the ICE
        // agent as they come (the host is ICE-lite and learns ours from our checks).
        *self.inner.ice_servers.lock().unwrap() = Some(servers);
        self.inner.wake.notify_one();
    }

    fn set_media_keys(&self, keys: KeyUpdate) {
        let inner = &self.inner;
        let now = now_ms();
        inner.sender.lock().unwrap().set_keys(&keys);
        let expired = {
            let mut rx = inner.receiver.lock().unwrap();
            rx.0.set_keys(&keys, now);
            let held = rx.1.take(now);
            // Queued while the receiver is still locked: a newer live frame cannot be decrypted
            // (the driver needs this lock) before the older held ones are in the queue.
            if !held.is_empty() {
                inner
                    .replay
                    .lock()
                    .unwrap()
                    .extend(held.into_iter().map(|h| h.data));
            }
            take_expired(&mut rx.3, now)
        };
        // Video frames that waited too long for these keys are gone: the video of their mids
        // skips to the next keyframe.
        for mid in expired {
            inner.video_gap(mid);
        }
        // The driver decrypts these before anything newer, in order (not on this thread, which
        // would race the driver's live frames of the same mids).
        inner.wake.notify_one();
        if !inner.keys_ready.swap(true, Ordering::SeqCst) {
            inner.emit(EngineEvent::KeysReady);
        }
    }

    fn close(&self) {
        let inner = &self.inner;
        // Give the relay ports back instead of letting them time out. Queued to the sockets here
        // and before the flag below, not by the driver: it holds the engine weakly and may be
        // gone when the last handle is dropped right after this, and it stops listening to the
        // sockets once the flag is set. Nothing is waited for.
        inner.net.lock().unwrap().release_relays();
        inner.closed.store(true, Ordering::SeqCst);
        inner.drop_streams();
        inner.rtc.lock().unwrap().disconnect();
        inner.set_state(MediaState::Closed);
        *inner.state.lock().unwrap() = MediaState::Closed;
        inner.wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loss_mark_travels_with_the_frame_it_precedes() {
        let (tx, rx) = std_mpsc::sync_channel::<(Vec<u8>, bool)>(4);
        let mut lost = false;
        queue_video(&tx, &mut lost, false, vec![1]);
        assert!(!lost);
        assert_eq!(rx.try_recv().unwrap(), (vec![1], true));
        queue_video(&tx, &mut lost, true, vec![2]);
        assert_eq!(rx.try_recv().unwrap(), (vec![2], false));
    }

    #[test]
    fn a_loss_behind_a_full_queue_marks_the_next_frame_not_an_older_one() {
        // CD7: the decoder is behind; a keyframe waits in the queue, then frames are lost (one
        // does not fit, one failed to decrypt). The delta after them carries the mark; the
        // keyframe and the frames before the loss do not.
        let (tx, rx) = std_mpsc::sync_channel::<(Vec<u8>, bool)>(2);
        let mut lost = false;
        queue_video(&tx, &mut lost, true, vec![1]); // the keyframe
        queue_video(&tx, &mut lost, true, vec![2]);
        queue_video(&tx, &mut lost, true, vec![3]); // does not fit
        assert!(lost, "the dropped frame is a loss for the next one");
        lost = true; // a frame that failed to decrypt (`video_gap`)
        assert_eq!(rx.try_recv().unwrap(), (vec![1], false));
        assert_eq!(rx.try_recv().unwrap(), (vec![2], false));
        queue_video(&tx, &mut lost, true, vec![4]); // the delta
        assert!(!lost);
        assert_eq!(rx.try_recv().unwrap(), (vec![4], true));
        queue_video(&tx, &mut lost, true, vec![5]);
        assert_eq!(rx.try_recv().unwrap(), (vec![5], false), "only once");
    }

    fn camera_rates(layers: usize) -> Rates {
        Rates {
            estimate: 0,
            camera_on: true,
            video_started: true,
            screen_nominal: None,
            screen_audio_on: false,
            camera_layers: layers,
            camera: [None; 3],
            screen: 0,
            audio: 0,
            screen_audio: 0,
        }
    }

    #[test]
    fn a_small_camera_budgets_two_layers_only() {
        let mut small = camera_rates(camera_layer_count(640, 360));
        small.allocate(64_000);
        assert_eq!(small.camera, [Some(150_000), Some(500_000), None]);
        // Nothing is asked for the layer that is never sent: no padding for it.
        assert_eq!(small.minimum(), u64::from(small.audio) + 650_000);
        assert_eq!(small.desired(64_000), (64_000 + 650_000) * 115 / 100);
        let mut large = camera_rates(camera_layer_count(1280, 720));
        large.allocate(64_000);
        assert_eq!(
            large.camera,
            [Some(150_000), Some(500_000), Some(1_200_000)]
        );
        assert_eq!(large.desired(64_000), (64_000 + 1_850_000) * 115 / 100);
    }

    #[test]
    fn a_small_camera_sends_q_and_h_only() {
        // 640x360: h is the picture, q half of it, no f.
        assert_eq!(
            [0, 1, 2].map(|i| camera_factor(i, 640, 360)),
            [Some(2), Some(1), None]
        );
        // 1280x720: f full, h half, q a quarter.
        assert_eq!(
            [0, 1, 2].map(|i| camera_factor(i, 1280, 720)),
            [Some(4), Some(2), Some(1)]
        );
    }

    #[test]
    fn a_wide_screen_is_fitted_into_1920_by_1080() {
        let wide = VideoFrame::filled(3440, 1440, 100);
        let f = fit(&wide, SCREEN_MAX.0, SCREEN_MAX.1);
        assert!(
            f.width <= 1920 && f.height <= 1080,
            "{}x{}",
            f.width,
            f.height
        );
        assert_eq!((f.width, f.height), (1920, 802));
        let small = VideoFrame::filled(1280, 720, 100);
        assert_eq!(fit(&small, 1920, 1080).width, 1280);
        let tall = VideoFrame::filled(1080, 2400, 100);
        assert_eq!(fit(&tall, 1920, 1080).height, 1080);
    }

    #[test]
    fn a_stopped_mids_receive_state_is_freed() {
        let mut r = Receiving::default();
        let (keep, gone) = (Mid::from("1"), Mid::from("2"));
        r.audio_seq.insert(keep, 5);
        r.audio_seq.insert(gone, 7);
        let (tx, _rx) = std_mpsc::sync_channel(1);
        r.video.insert(gone, (tx, None, false, "c/camera".into()));
        r.prune(|m| m == keep, &HashSet::new());
        assert_eq!(r.audio_seq.keys().copied().collect::<Vec<_>>(), [keep]);
        assert!(r.video.is_empty());
    }

    fn rtc() -> Rtc {
        Rtc::builder()
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp8(true)
            .build(Instant::now())
    }

    #[test]
    fn prune_follows_the_connections_own_receiving_state_and_stays_pruned() {
        let (mut host, mut me) = (rtc(), rtc());
        let mut api = host.sdp_api();
        let mid = api.add_media(
            MediaKind::Audio,
            Direction::SendOnly,
            Some("c2".into()),
            Some("audio".into()),
            None,
        );
        let (offer, pending) = api.apply().unwrap();
        let answer = me.sdp_api().accept_offer(offer).unwrap();
        host.sdp_api().accept_answer(pending, answer).unwrap();
        assert!(receives(&me, mid), "a sending host is received");

        let mut r = Receiving::default();
        let (tx, _rx) = std_mpsc::sync_channel(1);
        r.video.insert(mid, (tx, None, false, "c2/camera".into()));
        r.levels.insert("c2".into(), (vec![1], 1));
        r.levels.insert("c3".into(), (vec![1], 1));
        let live: HashSet<String> = ["c2".to_owned()].into();
        r.prune(|m| receives(&me, m), &live);
        assert!(r.video.contains_key(&mid) && r.stopped.is_empty());
        assert_eq!(r.levels.keys().collect::<Vec<_>>(), ["c2"], "c3 left");

        // The host stops the mid: it goes, and stays gone for frames still in flight.
        let mut api = host.sdp_api();
        api.set_direction(mid, Direction::Inactive);
        let (offer, pending) = api.apply().unwrap();
        let answer = me.sdp_api().accept_offer(offer).unwrap();
        host.sdp_api().accept_answer(pending, answer).unwrap();
        assert!(!receives(&me, mid));
        r.prune(|m| receives(&me, m), &HashSet::new());
        assert!(r.video.is_empty() && r.levels.is_empty());
        assert!(r.stopped.contains(&mid), "later frames must not rebuild it");
    }

    #[test]
    fn only_the_mids_with_expired_frames_get_a_gap() {
        let mut held = HashMap::new();
        let (old, young) = (Mid::from("1"), Mid::from("2"));
        note_held(&mut held, old, 1_000);
        note_held(&mut held, old, 1_300);
        note_held(&mut held, young, 1_400);
        let expired = take_expired(&mut held, 1_000 + sframe::FUTURE_BUFFER_MS + 1);
        assert_eq!(expired, vec![old]);
        assert!(held.is_empty());
    }
}
