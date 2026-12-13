// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Two engines connected directly over loopback (no host): the SDP methods, `SFrame` on every
//! frame (C-8: nothing is sent without keys; wrong keys decrypt nothing), audio from tone to
//! speakers, and a screen share from test pattern to decoded picture. The way through the real
//! SFU (simulcast layers, two desktops) is the desktop crate's `voice` test.
#![cfg(target_os = "linux")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harmony_client::chat::{KeyUpdate, MediaMember, MediaState, PeerMedia, TrackInfo};
use harmony_media::fake::{FakeAudio, FakeVideo};
use harmony_media::frame::tone_frequency;
use harmony_media::{
    AudioProcessing, EngineConfig, EngineEvent, MediaEngine, ScreenOptions, VideoFrame,
};
use tokio::sync::mpsc::UnboundedReceiver;

struct Side {
    engine: MediaEngine,
    events: UnboundedReceiver<EngineEvent>,
    audio: Arc<FakeAudio>,
    /// The mids the other side sends, as `rtc.tracks` would name them.
    remote: Arc<Mutex<Vec<TrackInfo>>>,
    conn: String,
}

fn side(conn: &str, freq: f64) -> Side {
    let audio = Arc::new(FakeAudio::tone(freq));
    let video = Arc::new(FakeVideo::new(640, 360, 30));
    let mut config = EngineConfig::new(
        audio.clone(),
        video.clone(),
        video,
        harmony_media::codec::native().unwrap(),
    );
    config.processing = AudioProcessing::off();
    config.bind = "127.0.0.1".parse().unwrap();
    let remote: Arc<Mutex<Vec<TrackInfo>>> = Arc::default();
    let r = remote.clone();
    let (engine, events) =
        MediaEngine::start(config, conn, Arc::new(move || r.lock().unwrap().clone())).unwrap();
    Side {
        engine,
        events,
        audio,
        remote,
        conn: conn.to_owned(),
    }
}

fn keys(conn: &str, leaf: u32, secret: u8) -> KeyUpdate {
    KeyUpdate {
        channel_id: "room".into(),
        connection_id: conn.into(),
        group_id: "group".into(),
        epoch: 1,
        epoch_secret: [secret; 32],
        own_leaf: Some(leaf),
        members: vec![
            MediaMember {
                leaf: 0,
                fid: "a@example.org".into(),
                session_id: "sa".into(),
            },
            MediaMember {
                leaf: 1,
                fid: "b@example.org".into(),
                session_id: "sb".into(),
            },
        ],
    }
}

/// `from` offers, `to` answers; `to` learns which mid carries which of `from`'s tracks.
async fn negotiate(from: &Side, to: &Side, fid: &str, session: &str) {
    let offer = from.engine.create_offer(false).await.unwrap();
    assert!(!offer.tracks.is_empty(), "the offer sends something");
    *to.remote.lock().unwrap() = offer
        .tracks
        .iter()
        .map(|t| TrackInfo {
            mid: t.mid.clone(),
            source: from.conn.clone(),
            fid: fid.into(),
            session_id: session.into(),
            track: t.track.clone(),
        })
        .collect();
    let answer = to.engine.accept_offer(offer.sdp).await.unwrap();
    from.engine.accept_answer(answer).await.unwrap();
}

async fn eventually(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn connected(s: &Side) {
    eventually("connected", 10, || {
        s.engine.state() == MediaState::Connected
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_flows_only_once_both_sides_have_the_same_keys() {
    let a = side("ca", 440.0);
    let b = side("cb", 0.0);
    assert_eq!(a.engine.state(), MediaState::New);
    negotiate(&a, &b, "a@example.org", "sa").await;
    connected(&a).await;
    connected(&b).await;

    // C-8: no keys, nothing sent.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let st = a.engine.stats();
    assert_eq!(st.audio_sent, 0);
    assert!(st.dropped_no_key > 0, "{st:?}");
    assert_eq!(b.engine.stats().audio_decoded, 0);

    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    eventually("B plays A's tone", 10, || {
        let tail = b.audio.played_tail(9600);
        (tone_frequency(&tail) - 440.0).abs() < 15.0
    })
    .await;
    let st = b.engine.stats();
    assert!(
        st.decrypted > 0 && st.audio_decoded > 0 && st.decrypt_failed == 0,
        "{st:?}"
    );
    assert!(a.engine.stats().audio_sent > 0);

    // Muted: nothing more is sent, B hears silence.
    a.engine.set_muted(true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let sent = a.engine.stats().audio_sent;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(a.engine.stats().audio_sent, sent);
    eventually("B hears silence", 5, || {
        b.audio
            .played_tail(4800)
            .iter()
            .all(|s| s.unsigned_abs() < 50)
    })
    .await;

    a.engine.close();
    assert_eq!(a.engine.state(), MediaState::Closed);
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_under_other_keys_are_dropped() {
    let a = side("ca", 440.0);
    let b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    connected(&b).await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 8));
    eventually("B rejects A's frames", 10, || {
        b.engine.stats().decrypt_failed > 10
    })
    .await;
    let st = b.engine.stats();
    assert_eq!((st.decrypted, st.audio_decoded), (0, 0), "{st:?}");
    assert!(b.audio.played().iter().all(|&s| s == 0));
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_share_renegotiates_and_arrives_as_decoded_pictures() {
    let mut a = side("ca", 440.0);
    let mut b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    connected(&a).await;

    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    // The engine asks for a new offer.
    let wanted = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(e) = a.events.recv().await {
            if matches!(e, EngineEvent::NegotiationNeeded) {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(wanted, Ok(true));
    negotiate(&a, &b, "a@example.org", "sa").await;
    let offer_tracks: Vec<String> = b
        .remote
        .lock()
        .unwrap()
        .iter()
        .map(|t| t.track.clone())
        .collect();
    assert_eq!(offer_tracks, ["audio", "screen"]);

    let picture: VideoFrame = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match b.events.recv().await {
                Some(EngineEvent::Video {
                    connection_id,
                    track,
                    frame,
                }) => {
                    assert_eq!((connection_id.as_str(), track.as_str()), ("ca", "screen"));
                    if frame.width == 640 {
                        return (*frame).clone();
                    }
                }
                Some(_) => {}
                None => panic!("events ended"),
            }
        }
    })
    .await
    .expect("a decoded screen picture");
    assert_eq!((picture.width, picture.height), (640, 360));
    let dark = picture.mean_luma(8, 20, 72, 280);
    let bright = picture.mean_luma(568, 20, 632, 280);
    assert!(
        (dark - 16.0).abs() < 15.0 && (bright - 219.0).abs() < 15.0,
        "{dark} {bright}"
    );
    assert!(a.engine.stats().video_sent > 0);
    a.engine.stop_screen();
    a.engine.close();
    b.engine.close();
}
