// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The platform side of the engine: audio devices, camera and screen capture. Each platform
//! implements these traits ([`crate::linux`] on Linux; Windows in V1k, macOS later), and every
//! implementation must pass the checks in [`crate::contract`].

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::frame::{AudioFrame, VideoFrame};

/// A boxed `Send` future.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Where captured audio goes: 10 ms frames of 48 kHz mono, called from the backend's thread.
pub type AudioSink = Arc<dyn Fn(AudioFrame) + Send + Sync>;
/// What plays: fills 10 ms (480 samples of 48 kHz mono) each call, from the backend's thread.
pub type AudioSource = Arc<dyn Fn(&mut [i16]) + Send + Sync>;
/// Where captured video goes, called from the backend's thread.
pub type VideoSink = Arc<dyn Fn(VideoFrame) + Send + Sync>;

/// What went wrong in the media layer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    /// No such device, or none at all.
    #[error("no device: {0}")]
    NoDevice(String),
    /// The user refused, or the portal denied access.
    #[error("not allowed: {0}")]
    Denied(String),
    /// This platform has no implementation (yet).
    #[error("not supported on this platform: {0}")]
    Unsupported(String),
    /// A codec, device or network failure.
    #[error("{0}")]
    Failed(String),
}

/// A capture device or output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// What to pass back to `open_*`.
    pub id: String,
    /// The name to show.
    pub name: String,
}

/// A running capture or playout; dropping it stops it. The sink or source is not called after
/// the drop returns (backends join their thread or stop their stream).
pub struct Stream {
    _keep: Box<dyn Send>,
    ended: Option<EndSignal>,
}

/// Set by a capture backend (with the reason, for the user) when its stream ended on its own:
/// the camera failed or was unplugged, the shared window was closed.
pub type EndSignal = Arc<Mutex<Option<String>>>;

impl Stream {
    /// Wraps whatever keeps the stream running.
    pub fn new(keep: impl Send + 'static) -> Self {
        Self {
            _keep: Box::new(keep),
            ended: None,
        }
    }

    /// Like [`new`](Self::new), for a capture that can end by itself: the backend sets `ended`.
    pub fn with_end(keep: impl Send + 'static, ended: EndSignal) -> Self {
        Self {
            _keep: Box::new(keep),
            ended: Some(ended),
        }
    }

    /// The signal of a capture that can end by itself.
    #[must_use]
    pub fn end_signal(&self) -> Option<EndSignal> {
        self.ended.clone()
    }
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Stream")
    }
}

/// Microphones and speakers.
pub trait AudioBackend: Send + Sync {
    /// The capture devices.
    fn inputs(&self) -> Vec<Device>;
    /// The playback devices.
    fn outputs(&self) -> Vec<Device>;
    /// Starts capturing from `device` (`None`: the system default) into `sink`, converted to
    /// 10 ms frames of 48 kHz mono.
    ///
    /// # Errors
    ///
    /// No such device, or it cannot be opened.
    fn open_input(&self, device: Option<&str>, sink: AudioSink) -> Result<Stream, MediaError>;
    /// Starts playing what `source` gives on `device` (`None`: the system default).
    ///
    /// # Errors
    ///
    /// No such device, or it cannot be opened.
    fn open_output(&self, device: Option<&str>, source: AudioSource) -> Result<Stream, MediaError>;
}

/// Cameras (on Linux through the Camera portal and PipeWire).
pub trait CameraBackend: Send + Sync {
    /// The cameras the user can choose from (empty: only the default one can be opened). Each
    /// [`Device::id`] can be passed to [`open`](Self::open).
    fn list(&self) -> BoxFuture<'static, Result<Vec<Device>, MediaError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Asks for access if needed and starts the camera (`None`: the default one; else a
    /// [`Device::id`] from [`list`](Self::list)), delivering I420 frames to `sink` at up to
    /// 30 fps and at most 1280x720. An id that is not (or no longer) there is
    /// [`MediaError::NoDevice`].
    fn open(
        &self,
        device: Option<String>,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>>;
}

/// What the screen share captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScreenSource {
    /// Let the user choose a monitor or a window.
    #[default]
    Any,
    /// A whole monitor.
    Monitor,
    /// One window.
    Window,
}

/// Screen share settings (harmony-voice §4.5: 1080p at 30 or 60 fps).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenOptions {
    /// Monitor, window or the user's choice.
    pub source: ScreenSource,
    /// Draw the cursor into the frames.
    pub cursor: bool,
    /// 30 or 60.
    pub fps: u32,
    /// Frames are scaled down to at most this height (1080).
    pub max_height: u32,
    /// Also share what the computer plays (the `screen_audio` track, harmony-voice §4.3).
    pub audio: bool,
}

impl Default for ScreenOptions {
    fn default() -> Self {
        Self {
            source: ScreenSource::Any,
            cursor: true,
            fps: 30,
            max_height: 1080,
            audio: false,
        }
    }
}

/// Screen capture (on Linux through the ScreenCast portal and PipeWire).
pub trait ScreenBackend: Send + Sync {
    /// Lets the user pick what to share (the system's dialog) and starts delivering I420
    /// frames to `sink`.
    fn open(
        &self,
        options: ScreenOptions,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>>;

    /// Starts capturing what the system plays (the default output's monitor), converted to
    /// 10 ms frames of 48 kHz mono, into `sink`. Called with the screen share when
    /// [`ScreenOptions::audio`] is set.
    ///
    /// # Errors
    ///
    /// No such source, or this backend cannot capture system audio (the default).
    fn open_audio(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        let _ = sink;
        Err(MediaError::Unsupported("system audio capture".into()))
    }
}
