// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Synthetic backends: a microphone playing a tone, speakers that record what they play, and a
//! camera and screen showing [`VideoFrame::test_pattern`]. Real-time paced, on threads of their
//! own, like real devices.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::backend::{
    AudioBackend, AudioSink, AudioSource, BoxFuture, CameraBackend, Device, MediaError,
    ScreenBackend, ScreenOptions, Stream, VideoSink,
};
use crate::frame::{AudioFrame, FRAME_SAMPLES, VideoFrame};

/// Stops and joins a ticker thread when dropped.
struct Ticker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Calls `tick(n)` every `period` on a thread of its own until the ticker is dropped.
fn ticker(period: Duration, mut tick: impl FnMut(u64) + Send + 'static) -> Ticker {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let thread = std::thread::spawn(move || {
        let start = Instant::now();
        let mut n = 0u32;
        while !s.load(Ordering::SeqCst) {
            tick(u64::from(n));
            n += 1;
            let next = start + period * n;
            if let Some(wait) = next.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
    });
    Ticker {
        stop,
        thread: Some(thread),
    }
}

/// A microphone that plays a sine (`freq` Hz; 0 for silence) and speakers that keep every
/// sample they were given.
#[derive(Default)]
pub struct FakeAudio {
    freq: f64,
    played: Arc<Mutex<Vec<i16>>>,
}

impl FakeAudio {
    /// A tone of `freq` Hz on the input.
    #[must_use]
    pub fn tone(freq: f64) -> Self {
        Self {
            freq,
            played: Arc::default(),
        }
    }

    /// Everything the speakers played so far.
    #[must_use]
    pub fn played(&self) -> Vec<i16> {
        self.played.lock().unwrap().clone()
    }

    /// The last `n` samples played.
    #[must_use]
    pub fn played_tail(&self, n: usize) -> Vec<i16> {
        let p = self.played.lock().unwrap();
        p[p.len().saturating_sub(n)..].to_vec()
    }
}

impl AudioBackend for FakeAudio {
    fn inputs(&self) -> Vec<Device> {
        vec![Device {
            id: "tone".into(),
            name: format!("Tone {} Hz", self.freq),
        }]
    }

    fn outputs(&self) -> Vec<Device> {
        vec![Device {
            id: "recorder".into(),
            name: "Recorder".into(),
        }]
    }

    fn open_input(&self, _device: Option<&str>, sink: AudioSink) -> Result<Stream, MediaError> {
        let freq = self.freq;
        let mut phase = 0.0;
        Ok(Stream::new(ticker(Duration::from_millis(10), move |_| {
            sink(AudioFrame::tone(freq, &mut phase));
        })))
    }

    fn open_output(
        &self,
        _device: Option<&str>,
        source: AudioSource,
    ) -> Result<Stream, MediaError> {
        let played = self.played.clone();
        Ok(Stream::new(ticker(Duration::from_millis(10), move |_| {
            let mut buf = vec![0i16; FRAME_SAMPLES];
            source(&mut buf);
            played.lock().unwrap().extend_from_slice(&buf);
        })))
    }
}

/// A camera or screen showing the test pattern at a fixed size and rate.
pub struct FakeVideo {
    /// Frame width.
    pub width: u32,
    /// Frame height.
    pub height: u32,
    /// Frames per second.
    pub fps: u32,
    /// Noise instead of the test pattern: nothing to compress, so every layer needs its full
    /// bit rate (bandwidth tests).
    pub noise: bool,
    /// A tone (Hz) to offer as the system audio of a screen share.
    pub audio_tone: Option<f64>,
}

impl FakeVideo {
    /// A `width` x `height` source at `fps`.
    #[must_use]
    pub fn new(width: u32, height: u32, fps: u32) -> Self {
        Self {
            width,
            height,
            fps,
            noise: false,
            audio_tone: None,
        }
    }

    /// The same source with a tone of `freq` Hz as its system audio.
    #[must_use]
    pub fn with_audio(mut self, freq: f64) -> Self {
        self.audio_tone = Some(freq);
        self
    }

    /// A `width` x `height` source of noise at `fps`.
    #[must_use]
    pub fn noisy(width: u32, height: u32, fps: u32) -> Self {
        Self {
            noise: true,
            ..Self::new(width, height, fps)
        }
    }

    fn start(&self, sink: VideoSink) -> Stream {
        let (w, h, noise) = (self.width, self.height, self.noise);
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        Stream::new(ticker(Duration::from_secs(1) / self.fps.max(1), move |n| {
            let mut frame = VideoFrame::test_pattern(w, h, n);
            if noise {
                for p in frame.y.iter_mut().chain(&mut frame.u).chain(&mut frame.v) {
                    // xorshift64
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    #[allow(clippy::cast_possible_truncation)]
                    let r = seed as u8;
                    *p = r;
                }
            }
            sink(frame);
        }))
    }
}

impl CameraBackend for FakeVideo {
    fn open(
        &self,
        _device: Option<String>,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        let stream = self.start(sink);
        Box::pin(async move { Ok(stream) })
    }
}

impl ScreenBackend for FakeVideo {
    fn open(
        &self,
        _options: ScreenOptions,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        let stream = self.start(sink);
        Box::pin(async move { Ok(stream) })
    }

    fn open_audio(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        let freq = self
            .audio_tone
            .ok_or_else(|| MediaError::Unsupported("system audio capture".into()))?;
        let mut phase = 0.0;
        Ok(Stream::new(ticker(Duration::from_millis(10), move |_| {
            sink(AudioFrame::tone(freq, &mut phase));
        })))
    }
}
