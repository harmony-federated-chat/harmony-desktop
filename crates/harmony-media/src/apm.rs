// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Audio processing of the microphone signal: echo cancellation (against what the speakers
//! play), noise suppression and automatic gain control, by WebRTC's AudioProcessing module on
//! Linux; a pass-through where the module is not built yet.

use crate::frame::FRAME_SAMPLES;

/// Which parts of the processing run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioProcessing {
    /// Echo cancellation.
    pub echo_cancel: bool,
    /// Noise suppression.
    pub noise_suppress: bool,
    /// Automatic gain control.
    pub gain_control: bool,
}

impl Default for AudioProcessing {
    fn default() -> Self {
        Self {
            echo_cancel: true,
            noise_suppress: true,
            gain_control: true,
        }
    }
}

impl AudioProcessing {
    /// Everything off (tests with pure tones).
    #[must_use]
    pub fn off() -> Self {
        Self {
            echo_cancel: false,
            noise_suppress: false,
            gain_control: false,
        }
    }
}

/// The processor of one connection: render frames (what plays) in, capture frames processed.
pub struct Apm {
    #[cfg(target_os = "linux")]
    inner: Option<crate::linux::apm::Processor>,
}

impl Apm {
    /// A processor doing `settings`.
    #[must_use]
    pub fn new(settings: AudioProcessing) -> Self {
        #[cfg(target_os = "linux")]
        {
            let on = settings.echo_cancel || settings.noise_suppress || settings.gain_control;
            Self {
                inner: on
                    .then(|| crate::linux::apm::Processor::new(settings))
                    .flatten(),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = settings;
            Self {}
        }
    }

    /// Processes 10 ms of microphone audio in place.
    pub fn process_capture(&mut self, frame: &mut [i16]) {
        debug_assert_eq!(frame.len(), FRAME_SAMPLES);
        #[cfg(target_os = "linux")]
        if let Some(p) = &mut self.inner {
            p.capture(frame);
        }
    }

    /// Tells the echo canceller what the speakers play (10 ms).
    pub fn process_render(&mut self, frame: &[i16]) {
        debug_assert_eq!(frame.len(), FRAME_SAMPLES);
        #[cfg(target_os = "linux")]
        if let Some(p) = &mut self.inner {
            p.render(frame);
        }
    }
}
