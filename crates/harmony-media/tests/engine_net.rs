// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The engine's network paths, two engines over loopback: TURN relay over UDP, TCP and TLS with
//! the host candidates blocked, fresh TURN credentials, STUN, and bandwidth adaptation on an
//! impaired link. The TURN and STUN tests need the coturn of `make test-turn` and are skipped
//! without it; the ICE-TCP path to the SFU is the desktop crate's `voice` tests.
#![cfg(any(target_os = "linux", windows))]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use harmony_client::chat::{IceServer, KeyUpdate, MediaMember, MediaState, PeerMedia, TrackInfo};
use harmony_media::fake::{FakeAudio, FakeVideo};
use harmony_media::frame::tone_frequency;
use harmony_media::{
    AudioProcessing, EngineConfig, IceOptions, Impairment, MediaEngine, ScreenOptions,
};
use hmac::{Hmac, Mac};

struct Side {
    engine: MediaEngine,
    audio: Arc<FakeAudio>,
    remote: Arc<Mutex<Vec<TrackInfo>>>,
    conn: String,
}

fn side(conn: &str, freq: f64, ice: IceOptions, video: FakeVideo) -> Side {
    let audio = Arc::new(FakeAudio::tone(freq));
    let video = Arc::new(video);
    let mut config = EngineConfig::new(
        audio.clone(),
        video.clone(),
        video,
        harmony_media::codec::native().unwrap(),
    );
    config.processing = AudioProcessing::off();
    config.bind = "127.0.0.1".parse().unwrap();
    config.ice = ice;
    let remote: Arc<Mutex<Vec<TrackInfo>>> = Arc::default();
    let r = remote.clone();
    let (engine, _events) =
        MediaEngine::start(config, conn, Arc::new(move || r.lock().unwrap().clone())).unwrap();
    Side {
        engine,
        audio,
        remote,
        conn: conn.to_owned(),
    }
}

fn keys(conn: &str, leaf: u32) -> KeyUpdate {
    let member = |leaf, fid: &str, session: &str| MediaMember {
        leaf,
        fid: fid.into(),
        session_id: session.into(),
    };
    KeyUpdate {
        channel_id: "room".into(),
        connection_id: conn.into(),
        group_id: "group".into(),
        epoch: 1,
        epoch_secret: [7; 32],
        own_leaf: Some(leaf),
        members: vec![
            member(0, "a@example.org", "sa"),
            member(1, "b@example.org", "sb"),
        ],
    }
}

/// A offers, B answers; both get keys.
async fn call(a: &Side, b: &Side) {
    let offer = a.engine.create_offer(false).await.unwrap();
    *b.remote.lock().unwrap() = offer
        .tracks
        .iter()
        .map(|t| TrackInfo {
            mid: t.mid.clone(),
            source: a.conn.clone(),
            fid: "a@example.org".into(),
            session_id: "sa".into(),
            track: t.track.clone(),
        })
        .collect();
    let answer = b.engine.accept_offer(offer.sdp).await.unwrap();
    a.engine.accept_answer(answer).await.unwrap();
    a.engine.set_media_keys(keys(&a.conn, 0));
    b.engine.set_media_keys(keys(&b.conn, 1));
}

async fn eventually(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn hears(s: &Side, freq: f64) -> bool {
    (tone_frequency(&s.audio.played_tail(9600)) - freq).abs() < 15.0
}

/// The coturn of `make test-turn`: its address, shared secret and CA (DER).
struct Turn {
    host: String,
    secret: String,
    ca: Vec<u8>,
}

fn turn() -> Option<Turn> {
    let (Ok(host), Ok(secret), Ok(ca)) = (
        std::env::var("HARMONY_TEST_TURN_HOST"),
        std::env::var("HARMONY_TEST_TURN_SECRET"),
        std::env::var("HARMONY_TEST_TURN_CA"),
    ) else {
        eprintln!("skipped: no TURN server (make test-turn)");
        return None;
    };
    let pem = std::fs::read_to_string(ca).unwrap();
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let ca = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .unwrap();
    Some(Turn { host, secret, ca })
}

impl Turn {
    /// A TURN server entry with REST credentials (harmony-voice §5.3), as `GET /ice-servers`
    /// gives them; `id` makes the user name differ between calls.
    fn server(&self, url: &str, id: &str) -> IceServer {
        let expiry = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600;
        let username = format!("{expiry}:{id}");
        let mut mac = Hmac::<sha1::Sha1>::new_from_slice(self.secret.as_bytes()).unwrap();
        mac.update(username.as_bytes());
        let credential =
            base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        IceServer {
            urls: vec![url.replace("HOST", &self.host)],
            username: Some(username),
            credential: Some(credential),
        }
    }

    fn relay_only(&self, udp: bool) -> IceOptions {
        IceOptions {
            udp,
            relay_only: true,
            tls_roots: vec![self.ca.clone()],
            ..IceOptions::default()
        }
    }
}

fn host_only() -> IceOptions {
    IceOptions::default()
}

/// A, relay-only (no host candidates; for TCP and TLS no UDP at all), calls B over each TURN
/// transport: B hears A, and everything A sent went through the relay.
#[tokio::test(flavor = "multi_thread")]
async fn relay_only_audio_flows_through_turn_over_udp_tcp_and_tls() {
    let Some(t) = turn() else { return };
    for (url, udp) in [
        ("turn:HOST:3478?transport=udp", true),
        ("turn:HOST:3478?transport=tcp", false),
        ("turns:HOST:5349?transport=tcp", false),
    ] {
        let a = side("ca", 440.0, t.relay_only(udp), FakeVideo::new(64, 64, 5));
        let b = side("cb", 0.0, host_only(), FakeVideo::new(64, 64, 5));
        a.engine.set_ice_servers(vec![t.server(url, "a")]);
        call(&a, &b).await;
        eventually(&format!("B hears A through {url}"), 20, || hears(&b, 440.0)).await;
        assert_eq!(a.engine.state(), MediaState::Connected);
        let st = a.engine.stats();
        assert!(st.relay_allocations >= 1, "{url}: {st:?}");
        assert!(st.sent_relayed > 0, "{url}: {st:?}");
        assert_eq!((st.sent_udp, st.sent_tcp), (0, 0), "{url}: {st:?}");
        a.engine.close();
        b.engine.close();
    }
}

/// New credentials (core refreshes them before they expire) make a new allocation; the call
/// goes on.
#[tokio::test(flavor = "multi_thread")]
async fn fresh_turn_credentials_make_a_new_allocation() {
    let Some(t) = turn() else { return };
    let url = "turn:HOST:3478?transport=udp";
    let a = side("ca", 440.0, t.relay_only(true), FakeVideo::new(64, 64, 5));
    let b = side("cb", 0.0, host_only(), FakeVideo::new(64, 64, 5));
    a.engine.set_ice_servers(vec![t.server(url, "first")]);
    call(&a, &b).await;
    eventually("B hears A", 20, || hears(&b, 440.0)).await;
    assert_eq!(a.engine.stats().relay_allocations, 1);

    a.engine.set_ice_servers(vec![t.server(url, "second")]);
    eventually("a second allocation", 10, || {
        a.engine.stats().relay_allocations == 2
    })
    .await;
    let decoded = b.engine.stats().audio_decoded;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(b.engine.stats().audio_decoded > decoded + 20);
    assert!(hears(&b, 440.0));
    a.engine.close();
    b.engine.close();
}

/// A STUN server gives a server-reflexive candidate (here the same address: no NAT on
/// loopback); the call itself goes directly.
#[tokio::test(flavor = "multi_thread")]
async fn stun_gathers_a_server_reflexive_candidate() {
    let Some(t) = turn() else { return };
    let a = side("ca", 440.0, host_only(), FakeVideo::new(64, 64, 5));
    let b = side("cb", 0.0, host_only(), FakeVideo::new(64, 64, 5));
    a.engine.set_ice_servers(vec![IceServer {
        urls: vec![format!("stun:{}:3478", t.host)],
        ..IceServer::default()
    }]);
    call(&a, &b).await;
    eventually("a server-reflexive candidate", 10, || {
        a.engine.stats().srflx_candidates >= 1
    })
    .await;
    eventually("B hears A", 10, || hears(&b, 440.0)).await;
    assert!(a.engine.stats().sent_udp > 0);
    a.engine.close();
    b.engine.close();
}

/// A's camera (noise: every layer needs its full rate) on a link that suddenly carries only
/// 300 kbit/s: the estimate and the sending rate drop, the top layers stop; after the link
/// recovers, so do they.
#[tokio::test(flavor = "multi_thread")]
async fn camera_bitrate_follows_the_bandwidth_estimate_on_an_impaired_link() {
    // 1280x720: a camera of at most 640x360 has two layers (V1t3b, M7), this test is about three.
    let a = side("ca", 440.0, host_only(), FakeVideo::noisy(1280, 720, 30));
    let b = side("cb", 0.0, host_only(), FakeVideo::new(64, 64, 5));
    call(&a, &b).await;
    eventually("connected", 10, || {
        a.engine.state() == MediaState::Connected
    })
    .await;
    a.engine.start_camera(None).await.unwrap();
    // The camera adds a track: negotiate again.
    call(&a, &b).await;
    eventually("all three layers at full rate", 30, || {
        let st = a.engine.stats();
        st.video_layers == 3 && st.video_bitrate >= 1_500_000
    })
    .await;

    a.engine
        .set_impairment(Some(Impairment { rate_bps: 300_000 }));
    eventually("the rate drops under the link's", 30, || {
        let st = a.engine.stats();
        st.estimate < 450_000 && st.video_bitrate < 350_000 && st.video_layers < 3
    })
    .await;
    // Audio still gets through.
    eventually("B hears A on the bad link", 10, || hears(&b, 440.0)).await;

    a.engine.set_impairment(None);
    eventually("the rate and the layers recover", 60, || {
        let st = a.engine.stats();
        st.video_layers == 3 && st.video_bitrate >= 1_500_000
    })
    .await;
    a.engine.close();
    b.engine.close();
}

/// An audio-only call's estimate falls to what the audio uses (a short congestion is enough,
/// and audio alone never shows more capacity). A screen share then starts from the starting
/// estimate again, not paced at the audio's rate: its first frames would otherwise wait in the
/// pacer for most of a second and then arrive in a burst (a late first picture, then a jump).
#[tokio::test(flavor = "multi_thread")]
async fn a_share_after_an_audio_only_call_does_not_start_at_the_audio_rate() {
    let a = side("ca", 440.0, host_only(), FakeVideo::new(1280, 720, 30));
    let b = side("cb", 0.0, host_only(), FakeVideo::new(64, 64, 5));
    call(&a, &b).await;
    eventually("connected", 10, || {
        a.engine.state() == MediaState::Connected
    })
    .await;
    a.engine
        .set_impairment(Some(Impairment { rate_bps: 40_000 }));
    eventually("the estimate drops to the audio's rate", 30, || {
        a.engine.stats().estimate < 200_000
    })
    .await;
    a.engine.set_impairment(None);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        a.engine.stats().estimate < 200_000,
        "audio alone does not raise it: {:?}",
        a.engine.stats()
    );
    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    let st = a.engine.stats();
    assert!(
        st.estimate >= 1_000_000 && st.video_bitrate >= 500_000,
        "{st:?}"
    );
    a.engine.close();
    b.engine.close();
}

/// Only the call's first video starts from the starting estimate: a camera or share restarted on
/// a link that is truly slow must not burst at that rate each time.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_video_does_not_restart_the_estimate() {
    let a = side("ca", 440.0, host_only(), FakeVideo::new(1280, 720, 30));
    let b = side("cb", 0.0, host_only(), FakeVideo::new(64, 64, 5));
    call(&a, &b).await;
    eventually("connected", 10, || {
        a.engine.state() == MediaState::Connected
    })
    .await;
    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    a.engine.stop_screen();
    a.engine
        .set_impairment(Some(Impairment { rate_bps: 40_000 }));
    eventually("the estimate drops to the audio's rate", 30, || {
        a.engine.stats().estimate < 200_000
    })
    .await;
    a.engine.set_impairment(None);
    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    let st = a.engine.stats();
    assert!(st.estimate < 200_000, "{st:?}");
    a.engine.close();
    b.engine.close();
}
