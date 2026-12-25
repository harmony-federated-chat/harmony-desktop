// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Nothing opens on a closed engine (V1t1b, M3): a camera, screen share, system audio, microphone
//! or speakers that finish opening after the call ended are dropped and report an error, so the
//! device is released and no capture goes on without a call.
#![cfg(any(target_os = "linux", windows))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use harmony_client::chat::{MediaState, PeerMedia};
use harmony_media::backend::BoxFuture;
use harmony_media::fake::{FakeAudio, FakeVideo};
use harmony_media::{
    AudioBackend, AudioProcessing, AudioSink, AudioSource, CameraBackend, Device, EngineConfig,
    MediaEngine, MediaError, ScreenBackend, ScreenOptions, Stream, VideoSink,
};

/// Holds an `open` until released, and counts the streams still alive.
#[derive(Default)]
struct Gate {
    armed: AtomicBool,
    entered: AtomicUsize,
    live: Arc<AtomicUsize>,
}

struct Alive(Arc<AtomicUsize>);
impl Drop for Alive {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Gate {
    fn wait(&self) {
        self.entered.fetch_add(1, Ordering::SeqCst);
        while self.armed.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    async fn wait_async(&self) {
        self.entered.fetch_add(1, Ordering::SeqCst);
        while self.armed.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    fn track(&self, s: Stream) -> Stream {
        self.live.fetch_add(1, Ordering::SeqCst);
        Stream::new((s, Alive(self.live.clone())))
    }
}

struct GatedAudio(Arc<FakeAudio>, Arc<Gate>);
impl AudioBackend for GatedAudio {
    fn inputs(&self) -> Vec<Device> {
        self.0.inputs()
    }
    fn outputs(&self) -> Vec<Device> {
        self.0.outputs()
    }
    fn open_input(&self, d: Option<&str>, sink: AudioSink) -> Result<Stream, MediaError> {
        self.1.wait();
        self.0.open_input(d, sink).map(|s| self.1.track(s))
    }
    fn open_output(&self, d: Option<&str>, src: AudioSource) -> Result<Stream, MediaError> {
        self.1.wait();
        self.0.open_output(d, src).map(|s| self.1.track(s))
    }
}

struct GatedVideo(Arc<FakeVideo>, Arc<Gate>, Arc<Gate>);
impl CameraBackend for GatedVideo {
    fn open(
        &self,
        device: Option<String>,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        let (inner, gate) = (self.0.clone(), self.1.clone());
        Box::pin(async move {
            gate.wait_async().await;
            CameraBackend::open(&*inner, device, sink)
                .await
                .map(|s| gate.track(s))
        })
    }
}
impl ScreenBackend for GatedVideo {
    fn open(
        &self,
        options: ScreenOptions,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        let (inner, gate) = (self.0.clone(), self.2.clone());
        Box::pin(async move {
            gate.wait_async().await;
            ScreenBackend::open(&*inner, options, sink)
                .await
                .map(|s| gate.track(s))
        })
    }
    fn open_audio(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        self.2.wait();
        self.0.open_audio(sink).map(|s| self.2.track(s))
    }
}

struct Rig {
    engine: MediaEngine,
    audio: Arc<Gate>,
    camera: Arc<Gate>,
    screen: Arc<Gate>,
}

fn rig() -> Rig {
    let (audio, camera, screen) = (
        Arc::new(Gate::default()),
        Arc::new(Gate::default()),
        Arc::new(Gate::default()),
    );
    let fake_audio = Arc::new(FakeAudio::tone(440.0));
    let fake_video = Arc::new(FakeVideo::new(320, 180, 30).with_audio(220.0));
    let video = Arc::new(GatedVideo(fake_video, camera.clone(), screen.clone()));
    let mut config = EngineConfig::new(
        Arc::new(GatedAudio(fake_audio, audio.clone())),
        video.clone(),
        video,
        harmony_media::codec::native().unwrap(),
    );
    config.processing = AudioProcessing::off();
    config.bind = "127.0.0.1".parse().unwrap();
    let (engine, _events) = MediaEngine::start(config, "c1", Arc::new(Vec::new)).unwrap();
    // The microphone and speakers of the start are open.
    assert_eq!(audio.live.load(Ordering::SeqCst), 2);
    audio.entered.store(0, Ordering::SeqCst);
    Rig {
        engine,
        audio,
        camera,
        screen,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Closes the engine (what core does when a call ends) off the async threads: it joins workers.
async fn close(engine: &MediaEngine) {
    let e = engine.clone();
    tokio::task::spawn_blocking(move || PeerMedia::close(&e))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_stops_sending_lets_go_of_its_devices_and_stays_connected() {
    let r = rig();
    r.engine.start_camera(None).await.unwrap();
    let e = r.engine.clone();
    tokio::task::spawn_blocking(move || PeerMedia::stop_sending(&e))
        .await
        .unwrap();
    assert_eq!(
        r.audio.live.load(Ordering::SeqCst),
        0,
        "microphone and speakers"
    );
    assert_eq!(r.camera.live.load(Ordering::SeqCst), 0, "the camera");
    assert_ne!(PeerMedia::state(&r.engine), MediaState::Closed);
    // Nothing is opened on a call that is being left.
    assert!(r.engine.start_camera(None).await.is_err());
    assert!(r.engine.set_input_device(Some("usb".into())).is_err());
    assert_eq!(r.audio.live.load(Ordering::SeqCst), 0);
    close(&r.engine).await;
    assert_eq!(PeerMedia::state(&r.engine), MediaState::Closed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_finishes_opening_after_close_is_dropped() {
    let r = rig();
    r.camera.armed.store(true, Ordering::SeqCst);
    let e = r.engine.clone();
    let start = tokio::spawn(async move { e.start_camera(None).await });
    until("the camera is being opened", || {
        r.camera.entered.load(Ordering::SeqCst) == 1
    })
    .await;
    close(&r.engine).await;
    r.camera.armed.store(false, Ordering::SeqCst);
    let res = start.await.unwrap();
    assert!(res.is_err(), "a closed engine takes no camera: {res:?}");
    assert_eq!(
        r.camera.live.load(Ordering::SeqCst),
        0,
        "the camera is released"
    );
    // Nothing is opened at all once closed.
    assert!(r.engine.start_camera(None).await.is_err());
    assert_eq!(r.camera.entered.load(Ordering::SeqCst), 1, "not even tried");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_share_that_finishes_opening_after_close_is_dropped() {
    let r = rig();
    r.screen.armed.store(true, Ordering::SeqCst);
    let e = r.engine.clone();
    let start = tokio::spawn(async move { e.start_screen(ScreenOptions::default()).await });
    until("the picker is open", || {
        r.screen.entered.load(Ordering::SeqCst) == 1
    })
    .await;
    close(&r.engine).await;
    r.screen.armed.store(false, Ordering::SeqCst);
    assert!(start.await.unwrap().is_err());
    assert_eq!(
        r.screen.live.load(Ordering::SeqCst),
        0,
        "the capture is released"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn system_audio_that_finishes_opening_after_close_is_dropped() {
    let r = rig();
    r.screen.armed.store(true, Ordering::SeqCst);
    let e = r.engine.clone();
    let start = tokio::spawn(async move {
        e.start_screen(ScreenOptions {
            audio: true,
            ..ScreenOptions::default()
        })
        .await
    });
    // The system audio opens first (on this thread: it blocks in the gate).
    until("the system audio is being opened", || {
        r.screen.entered.load(Ordering::SeqCst) == 1
    })
    .await;
    close(&r.engine).await;
    r.screen.armed.store(false, Ordering::SeqCst);
    assert!(start.await.unwrap().is_err());
    until("everything is released", || {
        r.screen.live.load(Ordering::SeqCst) == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_microphone_switch_that_finishes_after_close_is_dropped() {
    let r = rig();
    r.audio.armed.store(true, Ordering::SeqCst);
    let e = r.engine.clone();
    let switch = tokio::task::spawn_blocking(move || e.set_input_device(Some("usb".into())));
    until("the new microphone is being opened", || {
        r.audio.entered.load(Ordering::SeqCst) == 1
    })
    .await;
    close(&r.engine).await;
    r.audio.armed.store(false, Ordering::SeqCst);
    assert!(switch.await.unwrap().is_err());
    assert_eq!(
        r.audio.live.load(Ordering::SeqCst),
        0,
        "no device stays open"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_speaker_switch_that_finishes_after_close_is_dropped() {
    let r = rig();
    r.audio.armed.store(true, Ordering::SeqCst);
    let e = r.engine.clone();
    let switch = tokio::task::spawn_blocking(move || e.set_output_device(Some("hdmi".into())));
    until("the new speakers are being opened", || {
        r.audio.entered.load(Ordering::SeqCst) == 1
    })
    .await;
    close(&r.engine).await;
    r.audio.armed.store(false, Ordering::SeqCst);
    assert!(switch.await.unwrap().is_err());
    assert_eq!(
        r.audio.live.load(Ordering::SeqCst),
        0,
        "no device stays open"
    );
}
