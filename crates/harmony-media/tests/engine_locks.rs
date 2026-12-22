// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! V1t3b, races of the engine. M1: the engine never calls core's track lookup while it holds one
//! of its own locks. Core's lookup takes the session lock, which core holds while it closes the
//! engine; a lookup under `rtc` or `receiving` could deadlock a Leave that raced an offer or a
//! received frame. M9: two overlapping microphone switches leave the working one sending.
#![cfg(any(target_os = "linux", windows))]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harmony_client::chat::{KeyUpdate, MediaMember, MediaState, PeerMedia, TrackInfo};
use harmony_media::backend::AudioBackend;
use harmony_media::fake::{FakeAudio, FakeVideo};
use harmony_media::{
    AudioProcessing, AudioSink, AudioSource, Device, EngineConfig, MediaEngine, MediaError, Stream,
};

struct Side {
    engine: MediaEngine,
    remote: Arc<Mutex<Vec<TrackInfo>>>,
    conn: String,
}

/// An engine whose track lookup, once `blocking` is set, waits for the `session` lock (what
/// core's lookup does) and counts its calls in `entered`.
fn side(
    conn: &str,
    freq: f64,
    session: &Arc<Mutex<()>>,
    blocking: &Arc<AtomicBool>,
    entered: &Arc<AtomicUsize>,
) -> Side {
    side_with_audio(
        conn,
        Arc::new(FakeAudio::tone(freq)),
        session,
        blocking,
        entered,
    )
}

fn side_with_audio(
    conn: &str,
    audio: Arc<dyn AudioBackend>,
    session: &Arc<Mutex<()>>,
    blocking: &Arc<AtomicBool>,
    entered: &Arc<AtomicUsize>,
) -> Side {
    let video = Arc::new(FakeVideo::new(320, 180, 30));
    let mut config = EngineConfig::new(
        audio,
        video.clone(),
        video,
        harmony_media::codec::native().unwrap(),
    );
    config.processing = AudioProcessing::off();
    config.bind = "127.0.0.1".parse().unwrap();
    let remote: Arc<Mutex<Vec<TrackInfo>>> = Arc::default();
    let (r, session, blocking, entered) = (
        remote.clone(),
        session.clone(),
        blocking.clone(),
        entered.clone(),
    );
    let (engine, _events) = MediaEngine::start(
        config,
        conn,
        Arc::new(move || {
            if blocking.load(Ordering::SeqCst) {
                entered.fetch_add(1, Ordering::SeqCst);
                drop(session.lock().unwrap());
            }
            r.lock().unwrap().clone()
        }),
    )
    .unwrap();
    Side {
        engine,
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

async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// `a`'s offer; `b` learns the mids, answers only when asked to (the answer is returned).
async fn offer(a: &Side, b: &Side) -> String {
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
    offer.sdp
}

/// A deadlock leaves threads stuck that would hang the unwinding of a failed test as well: say so
/// and end the test process.
fn deadlocked(what: &str) -> ! {
    eprintln!("DEADLOCK: {what}");
    std::process::exit(101)
}

/// Leaving: the thread that holds the session lock closes the engine. Returns when it is done.
fn leave(
    engine: &MediaEngine,
    session: &Arc<Mutex<()>>,
    locked: std::sync::mpsc::Sender<()>,
    release: Arc<AtomicBool>,
) -> std::sync::mpsc::Receiver<()> {
    let (engine, session) = (engine.clone(), session.clone());
    let (done, left) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let guard = session.lock().unwrap();
        locked.send(()).unwrap();
        while !release.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        PeerMedia::close(&engine);
        drop(guard);
        let _ = done.send(());
    });
    left
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_while_an_offer_is_applied_does_not_deadlock() {
    let session = Arc::new(Mutex::new(()));
    let blocking = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicUsize::new(0));
    let a = side("ca", 440.0, &session, &Arc::default(), &Arc::default());
    let b = side("cb", 0.0, &session, &blocking, &entered);
    let sdp = offer(&a, &b).await;

    // Leave holds the session lock; the offer's lookup waits for it.
    blocking.store(true, Ordering::SeqCst);
    let (locked_tx, locked) = std::sync::mpsc::channel();
    let release = Arc::new(AtomicBool::new(false));
    let left = leave(&b.engine, &session, locked_tx, release.clone());
    locked.recv().unwrap();
    let e = b.engine.clone();
    let handle = tokio::runtime::Handle::current();
    let (applied_tx, applied) = std::sync::mpsc::channel();
    // Plain threads: a deadlock must fail the test, not hang the runtime's shutdown.
    std::thread::spawn(move || {
        let _ = handle.block_on(e.accept_offer(sdp));
        let _ = applied_tx.send(());
    });
    eventually("the offer asks core for the tracks", || {
        entered.load(Ordering::SeqCst) > 0
    })
    .await;
    release.store(true, Ordering::SeqCst);
    let done = left.recv_timeout(Duration::from_secs(5));
    let ok = done.is_ok() && applied.recv_timeout(Duration::from_secs(5)).is_ok();
    if !ok {
        deadlocked("closing waited on the offer, which waited on the session lock");
    }
    assert!(
        ok,
        "closing waited on the offer, which waited on the session lock"
    );
    assert_eq!(b.engine.state(), MediaState::Closed);
    a.engine.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_while_a_frame_looks_up_its_track_does_not_deadlock() {
    let session = Arc::new(Mutex::new(()));
    let blocking = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicUsize::new(0));
    let a = side("ca", 440.0, &session, &Arc::default(), &Arc::default());
    let b = side("cb", 0.0, &session, &blocking, &entered);
    let sdp = offer(&a, &b).await;
    let answer = b.engine.accept_offer(sdp).await.unwrap();
    a.engine.accept_answer(answer).await.unwrap();
    eventually("connected", || {
        a.engine.state() == MediaState::Connected && b.engine.state() == MediaState::Connected
    })
    .await;

    // Frames arrive for a mid B does not know yet; the lookup waits for the session lock.
    blocking.store(true, Ordering::SeqCst);
    let (locked_tx, locked) = std::sync::mpsc::channel();
    let release = Arc::new(AtomicBool::new(false));
    let left = leave(&b.engine, &session, locked_tx, release.clone());
    locked.recv().unwrap();
    a.engine.set_media_keys(keys("ca", 0));
    b.engine.set_media_keys(keys("cb", 1));
    eventually("a received frame asks core for its track", || {
        entered.load(Ordering::SeqCst) > 0
    })
    .await;
    release.store(true, Ordering::SeqCst);
    if left.recv_timeout(Duration::from_secs(5)).is_err() {
        deadlocked("closing waited on a lookup that waited on the session lock");
    }
    assert_eq!(b.engine.state(), MediaState::Closed);
    a.engine.close();
}

/// Holds the open of the "usb" microphone until released.
struct SlowUsb {
    inner: FakeAudio,
    hold: Arc<AtomicBool>,
    entered: Arc<AtomicBool>,
}

impl AudioBackend for SlowUsb {
    fn inputs(&self) -> Vec<Device> {
        self.inner.inputs()
    }
    fn outputs(&self) -> Vec<Device> {
        self.inner.outputs()
    }
    fn open_input(&self, d: Option<&str>, sink: AudioSink) -> Result<Stream, MediaError> {
        if d == Some("usb") {
            self.entered.store(true, Ordering::SeqCst);
            while self.hold.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.inner.open_input(d, sink)
    }
    fn open_output(&self, d: Option<&str>, src: AudioSource) -> Result<Stream, MediaError> {
        self.inner.open_output(d, src)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_microphone_switch_that_fails_after_a_slow_one_leaves_the_slow_one_sending() {
    let hold = Arc::new(AtomicBool::new(false));
    let slow_entered = Arc::new(AtomicBool::new(false));
    let audio = Arc::new(SlowUsb {
        inner: FakeAudio::tone(440.0),
        hold: hold.clone(),
        entered: slow_entered.clone(),
    });
    let no_session = Arc::new(Mutex::new(()));
    let a = side_with_audio("ca", audio, &no_session, &Arc::default(), &Arc::default());
    let b = side("cb", 0.0, &no_session, &Arc::default(), &Arc::default());
    let sdp = offer(&a, &b).await;
    let answer = b.engine.accept_offer(sdp).await.unwrap();
    a.engine.accept_answer(answer).await.unwrap();
    eventually("connected", || {
        a.engine.state() == MediaState::Connected && b.engine.state() == MediaState::Connected
    })
    .await;
    a.engine.set_media_keys(keys("ca", 0));
    b.engine.set_media_keys(keys("cb", 1));
    eventually("the microphone sends", || a.engine.stats().audio_sent > 0).await;

    // Choose "usb" (slow to open), then at once "nope" (cannot be opened).
    hold.store(true, Ordering::SeqCst);
    let e = a.engine.clone();
    let usb = std::thread::spawn(move || e.set_input_device(Some("usb".into())));
    eventually("usb is being opened", || {
        slow_entered.load(Ordering::SeqCst)
    })
    .await;
    let e = a.engine.clone();
    let refused = std::thread::spawn(move || e.set_input_device(Some("nope".into())));
    tokio::time::sleep(Duration::from_millis(200)).await;
    hold.store(false, Ordering::SeqCst);
    assert!(usb.join().unwrap().is_ok());
    assert!(refused.join().unwrap().is_err());

    let sent = a.engine.stats().audio_sent;
    eventually("the microphone that did open sends", || {
        a.engine.stats().audio_sent > sent + 5
    })
    .await;
    a.engine.close();
    b.engine.close();
}
