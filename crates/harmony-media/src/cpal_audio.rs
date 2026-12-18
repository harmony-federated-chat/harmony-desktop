// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Microphones and speakers through cpal: ALSA on Linux (served by PipeWire or PulseAudio),
//! WASAPI on Windows, CoreAudio on macOS. Each stream lives on a thread of its own (cpal
//! streams are not `Send` everywhere); the device's format is converted to and from 10 ms of
//! 48 kHz mono.

use std::sync::mpsc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::backend::{AudioBackend, AudioSink, AudioSource, Device, MediaError, Stream};
use crate::frame::{AudioFrame, FRAME_SAMPLES, SAMPLE_RATE};

/// The system's audio devices.
#[derive(Default)]
pub struct CpalAudio;

fn list(devices: Result<impl Iterator<Item = cpal::Device>, cpal::Error>) -> Vec<Device> {
    let Ok(devices) = devices else {
        return Vec::new();
    };
    devices
        .filter_map(|d| {
            Some(Device {
                id: d.id().ok()?.to_string(),
                name: d.description().ok()?.name().to_owned(),
            })
        })
        .collect()
}

fn find(input: bool, id: Option<&str>) -> Result<cpal::Device, MediaError> {
    let host = cpal::default_host();
    let found = match id {
        None if input => host.default_input_device(),
        None => host.default_output_device(),
        Some(id) => {
            let all = if input {
                host.input_devices().ok().map(|d| d.collect::<Vec<_>>())
            } else {
                host.output_devices().ok().map(|d| d.collect::<Vec<_>>())
            };
            all.into_iter()
                .flatten()
                .find(|d| d.id().is_ok_and(|d| d.to_string() == id))
        }
    };
    found.ok_or_else(|| MediaError::NoDevice(id.unwrap_or("default").to_owned()))
}

/// Linear resampling of mono audio between rates, keeping state across calls.
struct Resampler {
    ratio: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self {
            ratio: f64::from(from) / f64::from(to),
            pos: 0.0,
            last: 0.0,
        }
    }

    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.ratio - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            return;
        }
        // `pos` is relative to `last` (index -1 is `last`, 0 is input[0]).
        #[allow(clippy::cast_precision_loss)]
        let len = input.len() as f64;
        while self.pos < len - 1.0 {
            let i = self.pos.floor();
            #[allow(clippy::cast_possible_truncation)]
            let frac = (self.pos - i) as f32;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let i = (i + 1.0) as usize;
            let a = if i == 0 { self.last } else { input[i - 1] };
            let b = input[i];
            out.push(a + (b - a) * frac);
            self.pos += self.ratio;
        }
        self.pos -= len;
        if let Some(&l) = input.last() {
            self.last = l;
        }
    }
}

/// The speakers' side of a stream: 48 kHz mono frames from the source, resampled to the
/// device's rate and queued. Everything the callback uses is allocated here, not in the
/// callback (a period over 100 ms grows them once).
struct Playback {
    resampler: Resampler,
    device_rate: usize,
    ready: std::collections::VecDeque<f32>,
    frame: Vec<i16>,
    f: Vec<f32>,
    out: Vec<f32>,
}

impl Playback {
    fn new(device_rate: u32) -> Self {
        let rate = usize::try_from(device_rate).unwrap_or(48_000).max(1);
        Self {
            resampler: Resampler::new(SAMPLE_RATE, device_rate),
            device_rate: rate,
            ready: std::collections::VecDeque::with_capacity(rate / 5),
            frame: Vec::with_capacity(10 * FRAME_SAMPLES),
            f: Vec::with_capacity(10 * FRAME_SAMPLES),
            out: Vec::with_capacity(rate / 5),
        }
    }

    /// Makes sure `frames` device samples are queued. One request for the whole period, whole
    /// frames of it: the source sizes its lead from it (a long Bluetooth period needs more
    /// than a short one).
    fn provide(&mut self, frames: usize, source: &(dyn Fn(&mut [i16]) + Send + Sync)) {
        let rate48 = usize::try_from(SAMPLE_RATE).unwrap_or(48_000);
        while self.ready.len() < frames {
            let missing = frames - self.ready.len();
            let samples = (missing * rate48)
                .div_ceil(self.device_rate)
                .div_ceil(FRAME_SAMPLES)
                * FRAME_SAMPLES;
            self.frame.resize(samples, 0);
            source(&mut self.frame);
            self.f.clear();
            self.f
                .extend(self.frame.iter().map(|&s| f32::from(s) / 32768.0));
            self.out.clear();
            self.resampler.push(&self.f, &mut self.out);
            self.ready.extend(self.out.iter().copied());
        }
    }
}

/// Runs `build` on a thread of its own and keeps the stream alive until the returned
/// [`Stream`] is dropped.
fn on_thread(
    build: impl FnOnce() -> Result<cpal::Stream, MediaError> + Send + 'static,
) -> Result<Stream, MediaError> {
    let (ready_tx, ready_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let thread = std::thread::spawn(move || match build() {
        Ok(stream) => {
            if let Err(e) = stream.play() {
                let _ = ready_tx.send(Err(MediaError::Failed(e.to_string())));
                return;
            }
            let _ = ready_tx.send(Ok(()));
            let _ = stop_rx.recv();
            drop(stream);
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
        }
    });
    ready_rx
        .recv()
        .map_err(|_| MediaError::Failed("audio thread died".into()))??;
    Ok(Stream::new(StopOnDrop(Some((stop_tx, thread)))))
}

struct StopOnDrop(Option<(mpsc::Sender<()>, std::thread::JoinHandle<()>)>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some((tx, thread)) = self.0.take() {
            let _ = tx.send(());
            let _ = thread.join();
        }
    }
}

/// Which of a device's default configs to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigSide {
    Input,
    Output,
}

/// A microphone has an input config; an output device captured as loopback only has an output
/// config (cpal's WASAPI refuses `default_input_config` on a render device).
fn config_side(input: bool) -> ConfigSide {
    if input {
        ConfigSide::Input
    } else {
        ConfigSide::Output
    }
}

fn failed(e: impl std::fmt::Display) -> MediaError {
    MediaError::Failed(e.to_string())
}

/// Captures from an input device, or (`input: false`) from an output device: on WASAPI that is
/// loopback, what the speakers play.
fn capture(input: bool, device: Option<&str>, sink: AudioSink) -> Result<Stream, MediaError> {
    let device = device.map(str::to_owned);
    on_thread(move || {
        let dev = find(input, device.as_deref())?;
        let supported = match config_side(input) {
            ConfigSide::Input => dev.default_input_config(),
            ConfigSide::Output => dev.default_output_config(),
        }
        .map_err(failed)?;
        let format = supported.sample_format();
        let config = supported.config();
        let channels = usize::from(config.channels.max(1));
        let mut resampler = Resampler::new(config.sample_rate, SAMPLE_RATE);
        let mut mono = Vec::new();
        let mut pending: Vec<f32> = Vec::new();
        let mut take = move |samples: &mut dyn Iterator<Item = f32>| {
            mono.clear();
            let all: Vec<f32> = samples.collect();
            #[allow(clippy::cast_precision_loss)]
            mono.extend(
                all.chunks(channels)
                    .map(|c| c.iter().sum::<f32>() / c.len() as f32),
            );
            resampler.push(&mono, &mut pending);
            while pending.len() >= FRAME_SAMPLES {
                let samples = pending
                    .drain(..FRAME_SAMPLES)
                    .map(|s| {
                        #[allow(clippy::cast_possible_truncation)]
                        let v = (s * 32767.0).clamp(-32768.0, 32767.0) as i16;
                        v
                    })
                    .collect();
                sink(AudioFrame { samples });
            }
        };
        let err = |e| tracing::warn!("audio input: {e}");
        match format {
            cpal::SampleFormat::F32 => dev.build_input_stream::<f32, _, _>(
                config,
                move |d, _| take(&mut d.iter().copied()),
                err,
                None,
            ),
            cpal::SampleFormat::I16 => dev.build_input_stream::<i16, _, _>(
                config,
                move |d, _| take(&mut d.iter().map(|&s| f32::from(s) / 32768.0)),
                err,
                None,
            ),
            other => return Err(MediaError::Failed(format!("sample format {other}"))),
        }
        .map_err(failed)
    })
}

impl CpalAudio {
    /// Captures what the default output plays (WASAPI loopback) into `sink`, as 10 ms frames
    /// of 48 kHz mono: the system audio of a screen share.
    ///
    /// # Errors
    ///
    /// No output device, or loopback cannot be opened.
    #[cfg(windows)]
    pub fn open_loopback(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        capture(false, None, sink)
    }
}

impl AudioBackend for CpalAudio {
    fn inputs(&self) -> Vec<Device> {
        list(cpal::default_host().input_devices())
    }

    fn outputs(&self) -> Vec<Device> {
        list(cpal::default_host().output_devices())
    }

    fn open_input(&self, device: Option<&str>, sink: AudioSink) -> Result<Stream, MediaError> {
        capture(true, device, sink)
    }

    fn open_output(&self, device: Option<&str>, source: AudioSource) -> Result<Stream, MediaError> {
        let device = device.map(str::to_owned);
        on_thread(move || {
            let dev = find(false, device.as_deref())?;
            let supported = dev.default_output_config().map_err(failed)?;
            let format = supported.sample_format();
            let config = supported.config();
            let channels = usize::from(config.channels.max(1));
            let mut playback = Playback::new(config.sample_rate);
            let mut fill = move |len: usize, put: &mut dyn FnMut(usize, f32)| {
                let frames = len / channels;
                playback.provide(frames, &*source);
                for i in 0..frames {
                    let s = playback.ready.pop_front().unwrap_or(0.0);
                    for c in 0..channels {
                        put(i * channels + c, s);
                    }
                }
            };
            let err = |e| tracing::warn!("audio output: {e}");
            match format {
                cpal::SampleFormat::F32 => dev.build_output_stream::<f32, _, _>(
                    config,
                    move |d: &mut [f32], _| {
                        let len = d.len();
                        fill(len, &mut |i, s| d[i] = s);
                    },
                    err,
                    None,
                ),
                cpal::SampleFormat::I16 => dev.build_output_stream::<i16, _, _>(
                    config,
                    move |d: &mut [i16], _| {
                        let len = d.len();
                        #[allow(clippy::cast_possible_truncation)]
                        fill(len, &mut |i, s| d[i] = (s * 32767.0) as i16);
                    },
                    err,
                    None,
                ),
                other => return Err(MediaError::Failed(format!("sample format {other}"))),
            }
            .map_err(failed)
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn loopback_takes_the_config_of_the_output_device() {
        // cpal's WASAPI refuses `default_input_config` on a render device.
        assert_eq!(super::config_side(true), super::ConfigSide::Input);
        assert_eq!(super::config_side(false), super::ConfigSide::Output);
    }

    use super::*;

    /// The resampler holds back its last input sample, so a request for exactly the missing
    /// samples can come up one short: the callback must ask again, never play a 0.0.
    #[test]
    fn a_441_khz_period_is_always_filled_with_real_samples() {
        let source = |buf: &mut [i16]| buf.fill(8000);
        // Fresh state (the resampler's last sample is still the initial one) for every size.
        for frames in 1..2000 {
            let mut p = Playback::new(44_100);
            p.provide(frames, &source);
            assert!(p.ready.len() >= frames, "{frames}: {}", p.ready.len());
        }
        let mut p = Playback::new(44_100);
        // And a 10 ms period at 44.1 kHz, which no whole frame of 48 kHz audio matches.
        for _ in 0..50 {
            p.provide(441, &source);
            let got: Vec<f32> = p.ready.drain(..441).collect();
            assert!(got.iter().all(|&s| s > 0.2), "{got:?}");
        }
    }
}
