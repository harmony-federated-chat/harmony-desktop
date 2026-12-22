// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The desktop media engine of Harmony voice and video (harmony-voice §4, §6): one str0m
//! `PeerConnection` with the room's host, Opus audio, VP8 video with simulcast, SFrame on every
//! frame, audio processing (echo cancellation, noise suppression, gain control), and capture
//! and playout through backends.
//!
//! [`MediaEngine`] implements core's [`harmony_client::chat::PeerMedia`]; core drives the
//! signalling. What the engine needs from the platform sits behind three traits:
//! [`AudioBackend`] (microphone and speakers), [`CameraBackend`] and [`ScreenBackend`], plus
//! [`Codecs`] for the native codec libraries. Linux has them all ([`linux`]); a Windows (V1k)
//! or macOS backend implements the same traits. [`fake`] has synthetic ones (a tone, a test
//! pattern) for tests and demos, and [`contract`] the checks every backend must pass.
//!
//! How an application uses it (V1j): build an [`EngineConfig`], make the media factory with
//! [`MediaEngine::factory`], pass it to `ChatClient::voice_join`, and forward the engine's
//! [`EngineEvent`]s and core's `VoiceEvent::Tracks` with [`glue::drive`] (or by hand). See
//! [`MediaEngine`] for the calls (mute, camera, screen share, layer choice) and events
//! (connection state, decoded video, speaking levels).

// Product names (PipeWire, SFrame, WASAPI, ...) read badly in backticks; poisoned locks panic.
#![allow(clippy::doc_markdown, clippy::missing_panics_doc)]

pub mod apm;
pub mod backend;
pub mod codec;
pub mod contract;
pub mod convert;
pub mod cpal_audio;
mod engine;
pub mod fake;
pub mod frame;
pub mod glue;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(target_os = "linux", windows))]
mod native_apm;
#[cfg(any(target_os = "linux", windows))]
mod native_codecs;
mod net;
mod playout;
mod realtime;
mod stun;
pub mod throttle;
mod turn;
#[cfg(windows)]
pub mod windows;

pub use apm::AudioProcessing;
pub use backend::{
    AudioBackend, AudioSink, AudioSource, BoxFuture, CameraBackend, Device, MediaError,
    ScreenBackend, ScreenOptions, ScreenSource, Stream, VideoSink,
};
pub use codec::Codecs;
pub use engine::{EngineConfig, EngineEvent, EngineStats, MediaEngine, TrackLookup};
pub use frame::{AudioFrame, VideoFrame};
pub use net::{IceOptions, Impairment};
