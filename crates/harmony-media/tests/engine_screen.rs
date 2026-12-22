// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! V1t3b: a second screen share in one call. M8: the system audio's RTP clock goes on. v1i 9:
//! cancelling the second share's picker leaves the running share, its sound and its echo
//! cancellation as they were.
#![cfg(any(target_os = "linux", windows))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use harmony_media::backend::BoxFuture;
use harmony_media::fake::{FakeAudio, FakeVideo};
use harmony_media::{
    AudioProcessing, AudioSink, EngineConfig, MediaEngine, MediaError, ScreenBackend,
    ScreenOptions, Stream, VideoSink,
};

/// A screen backend whose picker can be held open and then cancelled.
struct Picker {
    inner: FakeVideo,
    hold: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    pickers: Arc<AtomicUsize>,
}

impl ScreenBackend for Picker {
    fn open(
        &self,
        options: ScreenOptions,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        let (hold, cancel, pickers) = (self.hold.clone(), self.cancel.clone(), self.pickers.clone());
        let opened = ScreenBackend::open(&self.inner, options, sink);
        Box::pin(async move {
            pickers.fetch_add(1, Ordering::SeqCst);
            while hold.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if cancel.load(Ordering::SeqCst) {
                return Err(MediaError::Denied("cancelled".into()));
            }
            opened.await
        })
    }
    fn open_audio(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        self.inner.open_audio(sink)
    }
}

struct Rig {
    engine: MediaEngine,
    hold: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    pickers: Arc<AtomicUsize>,
}

fn rig() -> Rig {
    let (hold, cancel, pickers) = (Arc::default(), Arc::default(), Arc::default());
    let video = Arc::new(FakeVideo::new(320, 180, 30).with_audio(220.0));
    let screen = Arc::new(Picker {
        inner: FakeVideo::new(320, 180, 30).with_audio(220.0),
        hold: Arc::clone(&hold),
        cancel: Arc::clone(&cancel),
        pickers: Arc::clone(&pickers),
    });
    let mut config = EngineConfig::new(
        Arc::new(FakeAudio::tone(440.0)),
        video,
        screen,
        harmony_media::codec::native().unwrap(),
    );
    config.processing = AudioProcessing::off();
    config.bind = "127.0.0.1".parse().unwrap();
    let (engine, _events) = MediaEngine::start(config, "c1", Arc::new(Vec::new)).unwrap();
    Rig {
        engine,
        hold,
        cancel,
        pickers,
    }
}

fn with_sound() -> ScreenOptions {
    ScreenOptions {
        audio: true,
        ..ScreenOptions::default()
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_share_with_sound_continues_the_rtp_time() {
    let r = rig();
    r.engine.start_screen(with_sound()).await.unwrap();
    until("the first share's sound runs", || {
        r.engine.screen_audio_clock() >= 4_800
    })
    .await;
    r.engine.stop_screen();
    let before = r.engine.screen_audio_clock();
    r.engine.start_screen(with_sound()).await.unwrap();
    assert!(
        r.engine.screen_audio_clock() >= before,
        "the clock went back to {} from {before}",
        r.engine.screen_audio_clock()
    );
    until("the second share's sound runs", || {
        r.engine.screen_audio_clock() >= before + 4_800
    })
    .await;
    harmony_client::chat::PeerMedia::close(&r.engine);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_second_picker_leaves_the_running_share_as_it_was() {
    let r = rig();
    r.engine.start_screen(with_sound()).await.unwrap();
    assert!(r.engine.screen_echo_cancel_active());
    until("the sound runs", || r.engine.screen_audio_clock() >= 4_800).await;

    r.hold.store(true, Ordering::SeqCst);
    r.cancel.store(true, Ordering::SeqCst);
    let e = r.engine.clone();
    let second = tokio::spawn(async move { e.start_screen(with_sound()).await });
    until("the second picker is open", || {
        r.pickers.load(Ordering::SeqCst) == 2
    })
    .await;
    // While the picker is open the old share's sound still has its echo cancellation, and only
    // the old capture sends.
    assert!(r.engine.screen_echo_cancel_active(), "during the picker");
    let before = r.engine.screen_audio_clock();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let during = r.engine.screen_audio_clock() - before;
    assert!(during <= 16_000, "two captures send: {during} samples in 300 ms");
    r.hold.store(false, Ordering::SeqCst);
    assert!(second.await.unwrap().is_err(), "cancelled");

    assert!(r.engine.screen_echo_cancel_active(), "after the cancel");
    let after = r.engine.screen_audio_clock();
    until("the running share's sound goes on", || {
        r.engine.screen_audio_clock() >= after + 4_800
    })
    .await;
    harmony_client::chat::PeerMedia::close(&r.engine);
}
