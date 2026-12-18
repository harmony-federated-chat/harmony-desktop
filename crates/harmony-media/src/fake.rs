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
    /// No microphone / no speakers at all (not even a default one).
    no_input: bool,
    no_output: bool,
    played: Arc<Mutex<Vec<i16>>>,
    /// The devices the streams were last opened with.
    input: Arc<Mutex<Option<String>>>,
    output: Arc<Mutex<Option<String>>>,
}

impl FakeAudio {
    /// A tone of `freq` Hz on the input.
    #[must_use]
    pub fn tone(freq: f64) -> Self {
        Self {
            freq,
            played: Arc::default(),
            ..Self::default()
        }
    }

    /// A machine without a microphone.
    #[must_use]
    pub fn without_input(mut self) -> Self {
        self.no_input = true;
        self
    }

    /// A machine without speakers.
    #[must_use]
    pub fn without_output(mut self) -> Self {
        self.no_output = true;
        self
    }

    /// The microphone the input was last opened with (`None`: the default).
    #[must_use]
    pub fn opened_input(&self) -> Option<String> {
        self.input.lock().unwrap().clone()
    }

    /// The speakers the output was last opened with (`None`: the default).
    #[must_use]
    pub fn opened_output(&self) -> Option<String> {
        self.output.lock().unwrap().clone()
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
        vec![
            Device {
                id: "tone".into(),
                name: format!("Tone {} Hz", self.freq),
            },
            Device {
                id: "usb".into(),
                name: "USB headset".into(),
            },
        ]
    }

    fn outputs(&self) -> Vec<Device> {
        vec![
            Device {
                id: "recorder".into(),
                name: "Recorder".into(),
            },
            Device {
                id: "hdmi".into(),
                name: "HDMI".into(),
            },
        ]
    }

    fn open_input(&self, device: Option<&str>, sink: AudioSink) -> Result<Stream, MediaError> {
        if self.no_input {
            return Err(MediaError::NoDevice("no microphone".into()));
        }
        if let Some(d) = device
            && !self.inputs().iter().any(|i| i.id == d)
        {
            return Err(MediaError::NoDevice(format!("no microphone {d}")));
        }
        *self.input.lock().unwrap() = device.map(str::to_owned);
        let freq = self.freq;
        let mut phase = 0.0;
        Ok(Stream::new(ticker(Duration::from_millis(10), move |_| {
            sink(AudioFrame::tone(freq, &mut phase));
        })))
    }

    fn open_output(&self, device: Option<&str>, source: AudioSource) -> Result<Stream, MediaError> {
        if self.no_output {
            return Err(MediaError::NoDevice("no speakers".into()));
        }
        if let Some(d) = device
            && !self.outputs().iter().any(|i| i.id == d)
        {
            return Err(MediaError::NoDevice(format!("no speakers {d}")));
        }
        *self.output.lock().unwrap() = device.map(str::to_owned);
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
    /// Frames after which the picture stands still: like a screen capture of an unchanging
    /// screen, no more frames come (`None`: frames keep coming).
    pub still_after: Option<u64>,
    /// Frames after which the capture ends by itself with this reason (like an unplugged
    /// camera or a closed shared window).
    pub ends_after: Option<(u64, String)>,
    /// The cameras `list` offers (id, name); empty: only the default one.
    cameras: Vec<(String, String)>,
    /// The device the camera was last opened with.
    opened: Arc<Mutex<Option<String>>>,
    /// Speakers whose output the system audio carries (the monitor of the default sink).
    monitor: Mutex<Option<Arc<Mutex<Vec<i16>>>>>,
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
            still_after: None,
            ends_after: None,
            cameras: Vec::new(),
            opened: Arc::default(),
            monitor: Mutex::new(None),
        }
    }

    /// Makes the system audio of a screen share carry what `speakers` play, like the monitor of
    /// the default output does (next to the tone, if any).
    pub fn monitor_of(&self, speakers: &FakeAudio) {
        *self.monitor.lock().unwrap() = Some(speakers.played.clone());
    }

    /// The same source offering these cameras (id, name) for the camera choice.
    #[must_use]
    pub fn with_cameras(mut self, cameras: &[(&str, &str)]) -> Self {
        self.cameras = cameras
            .iter()
            .map(|&(i, n)| (i.to_owned(), n.to_owned()))
            .collect();
        self
    }

    /// The device id the camera was last opened with (`None`: the default).
    #[must_use]
    pub fn opened(&self) -> Option<String> {
        self.opened.lock().unwrap().clone()
    }

    /// The same source with a tone of `freq` Hz as its system audio.
    #[must_use]
    pub fn with_audio(mut self, freq: f64) -> Self {
        self.audio_tone = Some(freq);
        self
    }

    /// The capture ends by itself after `frames` frames, telling `reason`.
    #[must_use]
    pub fn ends_after(mut self, frames: u64, reason: &str) -> Self {
        self.ends_after = Some((frames, reason.to_owned()));
        self
    }

    /// The same source standing still after `frames` frames (no more frames come).
    #[must_use]
    pub fn still_after(mut self, frames: u64) -> Self {
        self.still_after = Some(frames);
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
        let (w, h, noise, still) = (self.width, self.height, self.noise, self.still_after);
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let end = self.ends_after.clone();
        let signal = crate::backend::EndSignal::default();
        let sig = signal.clone();
        let ticking = ticker(Duration::from_secs(1) / self.fps.max(1), move |n| {
            if let Some((after, reason)) = &end
                && n >= *after
            {
                *sig.lock().unwrap() = Some(reason.clone());
                return;
            }
            if still.is_some_and(|s| n >= s) {
                return;
            }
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
        });
        Stream::with_end(ticking, signal)
    }
}

impl CameraBackend for FakeVideo {
    fn list(&self) -> BoxFuture<'static, Result<Vec<Device>, MediaError>> {
        let list = self
            .cameras
            .iter()
            .map(|(id, name)| Device {
                id: id.clone(),
                name: name.clone(),
            })
            .collect();
        Box::pin(async move { Ok(list) })
    }

    fn open(
        &self,
        device: Option<String>,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        if let Some(id) = &device
            && !self.cameras.is_empty()
            && !self.cameras.iter().any(|(i, _)| i == id)
        {
            let err = MediaError::NoDevice(format!("no camera {id}"));
            return Box::pin(async move { Err(err) });
        }
        *self.opened.lock().unwrap() = device;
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
        let monitor = self.monitor.lock().unwrap().clone();
        let freq = match (self.audio_tone, &monitor) {
            (Some(f), _) => f,
            (None, Some(_)) => 0.0,
            (None, None) => return Err(MediaError::Unsupported("system audio capture".into())),
        };
        let mut cursor = monitor.as_ref().map_or(0, |m| m.lock().unwrap().len());
        let mut phase = 0.0;
        Ok(Stream::new(ticker(Duration::from_millis(10), move |_| {
            let mut frame = if freq > 0.0 {
                AudioFrame::tone(freq, &mut phase)
            } else {
                AudioFrame {
                    samples: vec![0; FRAME_SAMPLES],
                }
            };
            if let Some(m) = &monitor {
                let m = m.lock().unwrap();
                if m.len() >= cursor + FRAME_SAMPLES {
                    for (o, s) in frame.samples.iter_mut().zip(&m[cursor..]) {
                        *o = o.saturating_add(*s);
                    }
                    cursor += FRAME_SAMPLES;
                }
            }
            sink(frame);
        })))
    }
}
