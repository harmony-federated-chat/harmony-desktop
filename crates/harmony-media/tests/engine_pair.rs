// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Two engines connected directly over loopback (no host): the SDP methods, `SFrame` on every
//! frame (C-8: nothing is sent without keys; wrong keys decrypt nothing), audio from tone to
//! speakers, and a screen share from test pattern to decoded picture. The way through the real
//! SFU (simulcast layers, two desktops) is the desktop crate's `voice` test.
#![cfg(any(target_os = "linux", windows))]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harmony_client::chat::{KeyUpdate, MediaMember, MediaState, PeerMedia, TrackInfo};
use harmony_media::backend::BoxFuture;
use harmony_media::fake::{FakeAudio, FakeVideo};
use harmony_media::frame::tone_frequency;
use harmony_media::{
    AudioProcessing, AudioSink, EngineConfig, EngineEvent, MediaEngine, MediaError, ScreenBackend,
    ScreenOptions, Stream, VideoFrame, VideoSink,
};
use tokio::sync::mpsc::UnboundedReceiver;

struct Side {
    engine: MediaEngine,
    events: UnboundedReceiver<EngineEvent>,
    audio: Arc<FakeAudio>,
    video: Arc<FakeVideo>,
    /// The mids the other side sends, as `rtc.tracks` would name them.
    remote: Arc<Mutex<Vec<TrackInfo>>>,
    conn: String,
}

fn side(conn: &str, freq: f64) -> Side {
    side_with(conn, freq, FakeVideo::new(640, 360, 30))
}

fn side_with(conn: &str, freq: f64, video: FakeVideo) -> Side {
    side_full(conn, FakeAudio::tone(freq), video, |_| {})
}

fn side_full(
    conn: &str,
    audio: FakeAudio,
    video: FakeVideo,
    tweak: impl FnOnce(&mut EngineConfig),
) -> Side {
    let audio = Arc::new(audio);
    let video = Arc::new(video);
    let mut config = EngineConfig::new(
        audio.clone(),
        video.clone(),
        video.clone(),
        harmony_media::codec::native().unwrap(),
    );
    config.processing = AudioProcessing::off();
    config.bind = "127.0.0.1".parse().unwrap();
    tweak(&mut config);
    let remote: Arc<Mutex<Vec<TrackInfo>>> = Arc::default();
    let r = remote.clone();
    let (engine, events) =
        MediaEngine::start(config, conn, Arc::new(move || r.lock().unwrap().clone())).unwrap();
    Side {
        engine,
        events,
        audio,
        video,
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

/// The first pictures of a video are sent before the receiver holds the keys (it joined while
/// the room rekeyed): it cannot decrypt the keyframe, and once it can decrypt it must not wait
/// for the sender's next periodic keyframe (10 s) but ask for one (PLI).
#[tokio::test(flavor = "multi_thread")]
async fn video_shows_soon_after_the_keys_arrive_late() {
    let mut a = side("ca", 440.0);
    let mut b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    connected(&a).await;
    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    eventually("B drops A's first frames for lack of keys", 10, || {
        b.engine.stats().decrypt_failed > 30 && a.engine.stats().keyframes_sent > 0
    })
    .await;
    while b.events.try_recv().is_ok() {}
    b.engine.set_media_keys(keys("cb", 1, 7));
    let shown = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match b.events.recv().await {
                Some(EngineEvent::Video { track, .. }) if track == "screen" => return,
                Some(_) => {}
                None => panic!("events ended"),
            }
        }
    })
    .await;
    assert!(
        shown.is_ok(),
        "no picture 3 s after the keys; a {:?}; b {:?}",
        a.engine.stats(),
        b.engine.stats()
    );
    a.engine.close();
    b.engine.close();
}

/// Frames lost on the way (here: they waited too long for a late key) break the chain of
/// references: the frames after them must not be decoded (they would show garbage, V1n: a
/// browser's share smeared into blocks on the desktop) until the next keyframe, which the
/// receiver asks for. The last good picture stays meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn after_lost_frames_nothing_is_shown_until_a_keyframe() {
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
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    eventually("B shows A's screen", 10, || {
        b.engine.stats().video_decoded > 10
    })
    .await;
    // The room rekeys and B's keys come late: A's frames of the new epoch wait at B, and those
    // that waited too long are dropped when the keys arrive; the rest follow a gap.
    let mut next = keys("ca", 0, 8);
    next.epoch = 2;
    a.engine.set_media_keys(next);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let keyframes = a.engine.stats().keyframes_sent;
    while b.events.try_recv().is_ok() {}
    let mut next = keys("cb", 1, 8);
    next.epoch = 2;
    b.engine.set_media_keys(next);
    let first = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match b.events.recv().await {
                Some(EngineEvent::Video { track, .. }) if track == "screen" => {
                    return a.engine.stats().keyframes_sent;
                }
                Some(_) => {}
                None => panic!("events ended"),
            }
        }
    })
    .await
    .expect("the picture comes back");
    assert!(
        first > keyframes,
        "a picture decoded from frames after the loss, before a keyframe; a {:?}; b {:?}",
        a.engine.stats(),
        b.engine.stats()
    );
    assert!(b.engine.stats().video_skipped > 0, "{:?}", b.engine.stats());
    a.engine.close();
    b.engine.close();
}

/// A screen that stands still sends no new captures (`PipeWire` delivers frames on change only).
/// The share must still reach a receiver that missed its first frames: the encoder repeats the
/// last picture now and then, and answers a keyframe request with a keyframe of it (V1n: a share
/// watched in the browser stayed blank).
#[tokio::test(flavor = "multi_thread")]
async fn a_still_screen_keeps_sending_and_reaches_a_late_receiver() {
    let mut a = side_with("ca", 440.0, FakeVideo::new(640, 360, 30).still_after(5));
    let mut b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    connected(&a).await;
    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    // The screen stood still before the track was even negotiated, and B holds no keys yet.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let sent = a.engine.stats().video_sent;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        a.engine.stats().video_sent > sent,
        "a still screen sends nothing; a {:?}",
        a.engine.stats()
    );
    while b.events.try_recv().is_ok() {}
    b.engine.set_media_keys(keys("cb", 1, 7));
    let shown = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match b.events.recv().await {
                Some(EngineEvent::Video { track, .. }) if track == "screen" => return,
                Some(_) => {}
                None => panic!("events ended"),
            }
        }
    })
    .await;
    assert!(
        shown.is_ok(),
        "no picture of the still screen 3 s after the keys; a {:?}; b {:?}",
        a.engine.stats(),
        b.engine.stats()
    );
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn screen_audio_is_a_track_of_its_own_next_to_the_voice() {
    // A speaks a 440 Hz tone and shares a screen whose system audio is 1000 Hz.
    let mut a = side_with("ca", 440.0, FakeVideo::new(640, 360, 30).with_audio(1000.0));
    let b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    connected(&a).await;

    a.engine
        .start_screen(ScreenOptions {
            audio: true,
            ..ScreenOptions::default()
        })
        .await
        .unwrap();
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    let tracks: Vec<String> = b
        .remote
        .lock()
        .unwrap()
        .iter()
        .map(|t| t.track.clone())
        .collect();
    assert_eq!(tracks, ["audio", "screen", "screen_audio"]);
    // Two audio streams of one sender are mixed, not one over the other: both tones are in
    // what B plays (a spectrum check through two single-frequency probes).
    eventually("B hears both tones", 15, || {
        let tail = b.audio.played_tail(9600);
        tone_power(&tail, 440.0) > 1e6 && tone_power(&tail, 1000.0) > 1e6
    })
    .await;

    assert!(a.engine.stats().screen_audio_sent > 0);

    // Muting the microphone keeps the screen's sound (voice 2.2); deafening silences both.
    a.engine.set_muted(true);
    eventually("B hears the screen, not the muted voice", 15, || {
        let tail = b.audio.played_tail(9600);
        tone_power(&tail, 440.0) < 1e4 && tone_power(&tail, 1000.0) > 1e6
    })
    .await;
    b.engine.set_deafened(true);
    eventually("a deafened B plays nothing", 5, || {
        tone_power(&b.audio.played_tail(9600), 1000.0) < 1e4
    })
    .await;
    b.engine.set_deafened(false);
    a.engine.set_muted(false);

    // Stopping the share stops the system audio too: the track goes inactive with the offer.
    a.engine.stop_screen();
    let sent = a.engine.stats().screen_audio_sent;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(a.engine.stats().screen_audio_sent, sent);
    a.engine.close();
    b.engine.close();
}

#[allow(clippy::cast_precision_loss)]
/// Goertzel power of `freq` Hz in 48 kHz `samples`.
fn tone_power(samples: &[i16], freq: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * freq / 48_000.0;
    let c = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &x in samples {
        let s0 = f64::from(x) + c * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - c * s1 * s2) / samples.len() as f64
}

#[tokio::test(flavor = "multi_thread")]
async fn a_share_whose_system_audio_cannot_open_starts_without_it_and_says_so() {
    let mut a = side("ca", 0.0);
    a.engine
        .start_screen(ScreenOptions {
            audio: true,
            ..ScreenOptions::default()
        })
        .await
        .unwrap();
    let mut told = false;
    while let Ok(e) = a.events.try_recv() {
        told |= matches!(e, EngineEvent::ScreenAudioUnavailable { .. });
    }
    assert!(told, "the engine reports that the share has no sound");
    a.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capture_that_ends_by_itself_is_reported() {
    let video =
        FakeVideo::new(640, 360, 30).ends_after(3, "The camera stopped delivering pictures.");
    let mut a = side_with("ca", 0.0, video);
    a.engine.start_camera(None).await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(e) = a.events.recv().await {
            if let EngineEvent::CaptureEnded { track, reason } = e {
                return (track, reason);
            }
        }
        panic!("events ended");
    })
    .await
    .expect("CaptureEnded");
    assert_eq!(ended.0, "camera");
    assert!(ended.1.contains("stopped delivering"));
    a.engine.stop_camera();
    a.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_camera_can_be_chosen_from_the_listed_ones() {
    let video = FakeVideo::new(640, 360, 30).with_cameras(&[("cam0", "Front"), ("cam1", "Desk")]);
    let a = side_with("ca", 0.0, video);
    let list = a.engine.cameras().await.unwrap();
    let list: Vec<(&str, &str)> = list.iter().map(|d| (&*d.id, &*d.name)).collect();
    assert_eq!(list, [("cam0", "Front"), ("cam1", "Desk")]);
    // A camera that is not there.
    let err = a
        .engine
        .start_camera(Some("cam9".into()))
        .await
        .unwrap_err();
    assert!(
        matches!(err, harmony_media::MediaError::NoDevice(_)),
        "{err}"
    );
    a.engine.start_camera(Some("cam1".into())).await.unwrap();
    assert_eq!(a.video.opened().as_deref(), Some("cam1"));
    a.engine.stop_camera();
    a.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sender_that_is_not_the_named_member_is_counted_and_reported_unverified() {
    let a = side("ca", 440.0);
    let mut b = side("cb", 0.0);
    // B is told the mid belongs to somebody else than the member who holds A's leaf.
    negotiate(&a, &b, "mallory@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    eventually("B counts the mismatches", 10, || {
        b.engine.stats().source_mismatch > 10
    })
    .await;
    assert_eq!(b.engine.stats().audio_decoded, 0);
    let mut unverified = false;
    while let Ok(e) = b.events.try_recv() {
        unverified |= matches!(
            e,
            EngineEvent::Verification { ref connection_id, ref track, verified: false }
                if connection_id == "ca" && track == "audio"
        );
    }
    assert!(unverified, "a Verification event for the sender");
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn received_screen_audio_has_its_own_volume_and_mute() {
    let mut a = side_with("ca", 440.0, FakeVideo::new(640, 360, 30).with_audio(1000.0));
    let b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    connected(&a).await;
    a.engine
        .start_screen(ScreenOptions {
            audio: true,
            ..ScreenOptions::default()
        })
        .await
        .unwrap();
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    eventually("B hears both", 15, || {
        let tail = b.audio.played_tail(9600);
        tone_power(&tail, 440.0) > 1e6 && tone_power(&tail, 1000.0) > 1e6
    })
    .await;
    assert!(b.engine.stats().screen_audio_decoded > 0);
    // Let the 200 ms window fill with the steady tone.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let full = tone_power(&b.audio.played_tail(9600), 1000.0);
    b.engine.set_screen_volume("ca", 0.5);
    eventually("half the volume is a quarter of the power", 5, || {
        let p = tone_power(&b.audio.played_tail(9600), 1000.0);
        p < full * 0.35 && p > full * 0.15
    })
    .await;
    b.engine.set_screen_volume("ca", 0.0);
    eventually("the muted share is silent, the voice is not", 5, || {
        let tail = b.audio.played_tail(9600);
        tone_power(&tail, 1000.0) < 1e4 && tone_power(&tail, 440.0) > 1e6
    })
    .await;
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_screen_audio_capture_does_not_carry_the_calls_own_playout() {
    // Somebody speaks 440 Hz into A's call (played on A's speakers). A shares its screen with
    // system audio: the monitor of A's output (that voice) plus a 1000 Hz tone of A's own. B
    // must hear A's tone, not the voice coming back.
    let mut a = side_with("ca", 0.0, FakeVideo::new(640, 360, 30).with_audio(1000.0));
    let b = side("cb", 0.0);
    a.video.monitor_of(&a.audio);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    connected(&a).await;
    let engine = a.engine.clone();
    let feeder = tokio::spawn(async move {
        let mut phase = 0.0;
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        loop {
            tick.tick().await;
            let f = harmony_media::AudioFrame::tone(440.0, &mut phase);
            let g = harmony_media::AudioFrame::tone(440.0, &mut phase);
            engine.inject_playout_for_tests("cx", &[f.samples, g.samples].concat());
        }
    });
    eventually("A plays the voice", 10, || {
        tone_power(&a.audio.played_tail(9600), 440.0) > 1e6
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let own_voice = tone_power(&a.audio.played_tail(9600), 440.0);
    a.engine
        .start_screen(ScreenOptions {
            audio: true,
            ..ScreenOptions::default()
        })
        .await
        .unwrap();
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    eventually("B hears A's own tone", 15, || {
        tone_power(&b.audio.played_tail(9600), 1000.0) > 1e6
    })
    .await;
    // Once the echo canceller has converged, the voice is far below A's own tone (both are
    // 10000 high; without cancellation the voice comes back at about the same power).
    tokio::time::sleep(Duration::from_millis(500)).await;
    eventually("B does not hear the voice", 20, || {
        let tail = b.audio.played_tail(9600);
        let (voice, own) = (tone_power(&tail, 440.0), tone_power(&tail, 1000.0));
        own > own_voice * 0.25 && voice < own * 0.05
    })
    .await;
    feeder.abort();
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn microphone_and_speakers_can_be_switched_during_the_call() {
    let a = side("ca", 440.0);
    let b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    eventually("B plays A's tone", 10, || {
        (tone_frequency(&b.audio.played_tail(9600)) - 440.0).abs() < 15.0
    })
    .await;
    assert_eq!(a.audio.opened_input(), None, "the default microphone");

    // Another microphone: the stream follows, and sending goes on (the RTP clock too).
    a.engine.set_input_device(Some("usb".into())).unwrap();
    assert_eq!(a.audio.opened_input().as_deref(), Some("usb"));
    let sent = a.engine.stats().audio_sent;
    eventually("A sends on", 5, || a.engine.stats().audio_sent > sent + 20).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(tone_power(&b.audio.played_tail(4800), 440.0) > 1e6);

    // Other speakers: B's playout continues on the new device.
    assert_eq!(b.audio.opened_output(), None);
    b.engine.set_output_device(Some("hdmi".into())).unwrap();
    assert_eq!(b.audio.opened_output().as_deref(), Some("hdmi"));
    let n = b.audio.played().len();
    eventually("B plays on", 5, || b.audio.played().len() > n + 4800).await;
    // An unknown device keeps the old one.
    assert!(a.engine.set_input_device(Some("nope".into())).is_err());
    assert_eq!(a.audio.opened_input().as_deref(), Some("usb"));
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_camera_can_be_switched_while_it_runs() {
    let a = side_with(
        "ca",
        0.0,
        FakeVideo::new(640, 360, 30).with_cameras(&[("c1", "One"), ("c2", "Two")]),
    );
    a.engine.start_camera(Some("c1".into())).await.unwrap();
    assert_eq!(a.video.opened().as_deref(), Some("c1"));
    a.engine.switch_camera(Some("c2".into())).await.unwrap();
    assert_eq!(a.video.opened().as_deref(), Some("c2"));
    // A camera that cannot be opened leaves the running one alone.
    assert!(a.engine.switch_camera(Some("c9".into())).await.is_err());
    assert_eq!(a.video.opened().as_deref(), Some("c2"));
    a.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_own_camera_and_screen_are_previewed_even_before_anyone_listens() {
    let mut a = side("ca", 0.0);
    a.engine.start_camera(None).await.unwrap();
    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    let mut seen: Vec<(String, u32)> = Vec::new();
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end
        && !(seen.iter().any(|(t, _)| t == "camera") && seen.iter().any(|(t, _)| t == "screen"))
    {
        if let Ok(Some(EngineEvent::Preview { track, frame })) =
            tokio::time::timeout(Duration::from_millis(200), a.events.recv()).await
        {
            seen.push((track, frame.height));
        }
    }
    assert!(
        seen.iter()
            .any(|(t, h)| t == "camera" && *h > 0 && *h <= 360),
        "{seen:?}"
    );
    assert!(seen.iter().any(|(t, _)| t == "screen"), "{seen:?}");
    // About 15 a second at most, not the camera's 30.
    let n = seen.len();
    assert!(n < 80, "{n} previews in the wait");
    a.engine.close();
}

fn video_section(sdp: &str) -> &str {
    let from = sdp.find("m=video").expect("a video section");
    let rest = &sdp[from + 1..];
    &sdp[from..from + 1 + rest.find("\nm=").unwrap_or(rest.len())]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_stopped_and_started_before_the_answer_is_turned_back_on() {
    let a = side("ca", 0.0);
    let b = side("cb", 0.0);
    a.engine.start_camera(None).await.unwrap();
    negotiate(&a, &b, "a@example.org", "sa").await;
    // Stop: the next offer turns the camera inactive; it starts again before that is answered.
    a.engine.stop_camera();
    let off = a.engine.create_offer(false).await.unwrap();
    assert!(
        video_section(&off.sdp).contains("a=inactive"),
        "{}",
        off.sdp
    );
    a.engine.start_camera(None).await.unwrap();
    let answer = b.engine.accept_offer(off.sdp).await.unwrap();
    a.engine.accept_answer(answer).await.unwrap();
    // The camera is wanted but the negotiated direction is inactive: the next offer fixes it.
    let again = a.engine.create_offer(false).await.unwrap();
    assert!(
        video_section(&again.sdp).contains("a=sendonly"),
        "{}",
        video_section(&again.sdp)
    );
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_the_camera_needs_no_new_offer() {
    let mut a = side_with(
        "ca",
        0.0,
        FakeVideo::new(640, 360, 30).with_cameras(&[("c1", "One"), ("c2", "Two")]),
    );
    let wanted = |a: &mut Side| {
        let mut n = 0;
        while let Ok(e) = a.events.try_recv() {
            n += usize::from(matches!(e, EngineEvent::NegotiationNeeded));
        }
        n
    };
    a.engine.start_camera(Some("c1".into())).await.unwrap();
    assert_eq!(wanted(&mut a), 1, "the first start adds a track");
    a.engine.switch_camera(Some("c2".into())).await.unwrap();
    assert_eq!(wanted(&mut a), 0, "a switch changes no track");
    a.engine.stop_camera();
    assert_eq!(wanted(&mut a), 1);
    a.engine.stop_camera();
    assert_eq!(
        wanted(&mut a),
        0,
        "stopping what is not running changes nothing"
    );
    a.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_can_be_joined_without_a_microphone_or_speakers() {
    let mut a = side_full(
        "ca",
        FakeAudio::tone(0.0).without_input().without_output(),
        FakeVideo::new(640, 360, 30),
        |_| {},
    );
    let mut told = None;
    while let Ok(e) = a.events.try_recv() {
        if let EngineEvent::NoAudioDevice { mic, speakers } = e {
            told = Some((mic, speakers));
        }
    }
    assert_eq!(told, Some((true, true)));
    // It still negotiates and can listen (nothing to play on, nothing to send).
    let b = side("cb", 440.0);
    negotiate(&b, &a, "b@example.org", "sb").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    a.engine.close();
    b.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_device_that_is_gone_falls_back_to_the_default_one() {
    let mut a = side_full(
        "ca",
        FakeAudio::tone(440.0),
        FakeVideo::new(640, 360, 30),
        |c| {
            c.input_device = Some("unplugged".into());
            c.output_device = Some("unplugged".into());
        },
    );
    assert_eq!(a.audio.opened_input(), None, "the default microphone");
    assert_eq!(a.audio.opened_output(), None, "the default speakers");
    while let Ok(e) = a.events.try_recv() {
        assert!(!matches!(e, EngineEvent::NoAudioDevice { .. }), "{e:?}");
    }
    a.engine.close();
}

/// A capture that gives one picture, then another 10 ms later, then nothing (a screen that
/// changed twice and stood still).
struct TwoQuickFrames;

impl ScreenBackend for TwoQuickFrames {
    fn open(
        &self,
        _options: ScreenOptions,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        drop(std::thread::spawn(move || {
            sink(VideoFrame::filled(640, 360, 50));
            std::thread::sleep(Duration::from_millis(10));
            sink(VideoFrame::filled(640, 360, 200));
        }));
        Box::pin(async { Ok(Stream::new(())) })
    }
    fn open_audio(&self, _sink: AudioSink) -> Result<Stream, MediaError> {
        Err(MediaError::Unsupported("system audio".into()))
    }
}

/// CD11 / M5 at the engine: of two frames 10 ms apart the encoder sends the last one, so the
/// receiver ends on the final picture (a queue that dropped the newest frame would end on the
/// first, which the encoder then repeats).
#[tokio::test(flavor = "multi_thread")]
async fn the_encoder_sends_the_last_of_two_quick_frames() {
    let mut a = side_full(
        "ca",
        FakeAudio::tone(0.0),
        FakeVideo::new(640, 360, 30),
        |c| c.screen = Arc::new(TwoQuickFrames),
    );
    let mut b = side("cb", 0.0);
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    connected(&a).await;
    a.engine
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    let mut last = None;
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end {
        if let Ok(Some(EngineEvent::Video { track, frame, .. })) =
            tokio::time::timeout(Duration::from_millis(100), b.events.recv()).await
            && track == "screen"
        {
            last = Some(frame.mean_luma(8, 8, 632, 352));
        }
    }
    let last = last.expect("a screen picture arrived");
    assert!(
        (last - 200.0).abs() < 25.0,
        "the last picture is {last}, not 200"
    );
    a.engine.close();
    b.engine.close();
}

/// CD11 / M8: the system audio's RTP time as the packets carry it goes on after a second share,
/// read on the wire (not the engine's own counter).
#[tokio::test(flavor = "multi_thread")]
async fn a_second_share_with_sound_continues_the_rtp_time_on_the_wire() {
    let mut a = side_full(
        "ca",
        FakeAudio::tone(0.0).without_input(),
        FakeVideo::new(640, 360, 30).with_audio(1000.0),
        |_| {},
    );
    let b = side("cb", 0.0);
    // (ssrc, rtp timestamp) of every RTP packet sent; with no microphone the only audio
    // stream is the share's sound (its timestamps step by 960 samples per packet).
    let wire: Arc<Mutex<Vec<(u32, u32)>>> = Arc::default();
    let w = wire.clone();
    a.engine.tap_wire(Arc::new(move |d: &[u8]| {
        // RTP version 2, not RTCP (payload types 192 to 223 are RTCP).
        if d.len() >= 12 && d[0] >> 6 == 2 && !(192..=223).contains(&d[1]) {
            let ts = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
            let ssrc = u32::from_be_bytes([d[8], d[9], d[10], d[11]]);
            w.lock().unwrap().push((ssrc, ts));
        }
    }));
    negotiate(&a, &b, "a@example.org", "sa").await;
    a.engine.set_media_keys(keys("ca", 0, 7));
    b.engine.set_media_keys(keys("cb", 1, 7));
    connected(&a).await;
    let share = ScreenOptions {
        audio: true,
        ..ScreenOptions::default()
    };
    a.engine.start_screen(share).await.unwrap();
    while let Some(e) = a.events.recv().await {
        if matches!(e, EngineEvent::NegotiationNeeded) {
            break;
        }
    }
    negotiate(&a, &b, "a@example.org", "sa").await;
    // The audio stream: the SSRC whose timestamps step by 960.
    let audio = |wire: &[(u32, u32)]| -> Vec<u32> {
        let mut ssrcs: Vec<u32> = wire.iter().map(|p| p.0).collect();
        ssrcs.dedup();
        ssrcs
            .into_iter()
            .find(|s| {
                let ts: Vec<u32> = wire.iter().filter(|p| p.0 == *s).map(|p| p.1).collect();
                ts.windows(2).any(|w| w[1].wrapping_sub(w[0]) == 960)
            })
            .map_or_else(Vec::new, |s| {
                wire.iter().filter(|p| p.0 == s).map(|p| p.1).collect()
            })
    };
    eventually("the first share's sound is on the wire", 15, || {
        audio(&wire.lock().unwrap()).len() >= 20
    })
    .await;
    a.engine.stop_screen();
    let before = *audio(&wire.lock().unwrap()).last().unwrap();
    let count = audio(&wire.lock().unwrap()).len();
    a.engine.start_screen(share).await.unwrap();
    eventually("the second share's sound is on the wire", 15, || {
        audio(&wire.lock().unwrap()).len() >= count + 20
    })
    .await;
    let all = audio(&wire.lock().unwrap());
    let after = all[count..].iter().copied().min().unwrap();
    // Time goes on from where it was (a restarted clock would be near 0), by about the time the
    // restart took: never back, never a jump of seconds.
    let step = after.wrapping_sub(before);
    assert!(
        (1..48_000 * 3).contains(&step),
        "before {before}, after {after}: a step of {step} samples"
    );
    a.engine.close();
    b.engine.close();
}
