// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! WebRTC's AudioProcessing module (the `webrtc-audio-processing` crate, bundled build).

use webrtc_audio_processing::config::{
    AdaptiveDigital, Config, EchoCanceller, GainController, GainController2, NoiseSuppression,
};

use crate::apm::AudioProcessing;
use crate::frame::SAMPLE_RATE;

/// One AudioProcessing instance at 48 kHz mono.
pub struct Processor {
    apm: webrtc_audio_processing::Processor,
    buf: Vec<f32>,
}

impl Processor {
    /// `None` when the module cannot be made (the engine then sends unprocessed audio).
    pub fn new(settings: AudioProcessing) -> Option<Self> {
        let apm = webrtc_audio_processing::Processor::new(SAMPLE_RATE).ok()?;
        let config = Config {
            echo_canceller: settings.echo_cancel.then_some(EchoCanceller::Full {
                stream_delay_ms: None,
            }),
            noise_suppression: settings.noise_suppress.then(NoiseSuppression::default),
            gain_controller: settings.gain_control.then(|| {
                GainController::GainController2(GainController2 {
                    adaptive_digital: Some(AdaptiveDigital::default()),
                    ..GainController2::default()
                })
            }),
            ..Config::default()
        };
        apm.set_config(config);
        Some(Self {
            apm,
            buf: Vec::new(),
        })
    }

    fn load(&mut self, frame: &[i16]) {
        self.buf.clear();
        self.buf
            .extend(frame.iter().map(|&s| f32::from(s) / f32::from(i16::MAX)));
    }

    /// Processes 10 ms of microphone audio in place.
    pub fn capture(&mut self, frame: &mut [i16]) {
        self.load(frame);
        if self.apm.process_capture_frame([&mut self.buf[..]]).is_ok() {
            for (o, s) in frame.iter_mut().zip(&self.buf) {
                #[allow(clippy::cast_possible_truncation)]
                let v = (s * f32::from(i16::MAX)).clamp(-32768.0, 32767.0) as i16;
                *o = v;
            }
        }
    }

    /// What the speakers play (10 ms), for the echo canceller.
    pub fn render(&mut self, frame: &[i16]) {
        self.load(frame);
        let _ = self.apm.analyze_render_frame([&mut self.buf[..]]);
    }
}
