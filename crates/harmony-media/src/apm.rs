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
    /// Which processor this is (tests tell a converged one from a fresh one).
    id: u64,
    #[cfg(any(target_os = "linux", windows))]
    inner: Option<crate::native_apm::Processor>,
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Apm {
    /// The processor's number: no two made have the same.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// A processor doing `settings`.
    #[must_use]
    pub fn new(settings: AudioProcessing) -> Self {
        #[cfg(any(target_os = "linux", windows))]
        {
            let on = settings.echo_cancel || settings.noise_suppress || settings.gain_control;
            Self {
                id: next_id(),
                inner: on
                    .then(|| crate::native_apm::Processor::new(settings))
                    .flatten(),
            }
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = settings;
            Self { id: next_id() }
        }
    }

    /// Processes 10 ms of microphone audio in place.
    pub fn process_capture(&mut self, frame: &mut [i16]) {
        debug_assert_eq!(frame.len(), FRAME_SAMPLES);
        #[cfg(any(target_os = "linux", windows))]
        if let Some(p) = &mut self.inner {
            p.capture(frame);
        }
    }

    /// Tells the echo canceller what the speakers play (10 ms).
    pub fn process_render(&mut self, frame: &[i16]) {
        debug_assert_eq!(frame.len(), FRAME_SAMPLES);
        #[cfg(any(target_os = "linux", windows))]
        if let Some(p) = &mut self.inner {
            p.render(frame);
        }
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
mod tests {
    use super::*;

    /// Deterministic noise, 10 ms.
    fn noise(seed: &mut u64) -> Vec<i16> {
        (0..FRAME_SAMPLES)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 7;
                *seed ^= *seed << 17;
                #[allow(clippy::cast_possible_truncation)]
                let v = (*seed % 8000) as i16 - 4000;
                v
            })
            .collect()
    }

    fn power(s: &[i16]) -> f64 {
        s.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / s.len() as f64
    }

    /// Echo cancel only (the screen-audio monitor's setting) removes a delayed copy of what the
    /// speakers played and keeps a different sound next to it.
    #[test]
    fn echo_only_processing_removes_the_playout_and_keeps_other_sound() {
        let mut apm = Apm::new(AudioProcessing {
            echo_cancel: true,
            noise_suppress: false,
            gain_control: false,
        });
        let mut seed = 0x1234_5678_9abc_def1_u64;
        let delay = 4; // 40 ms between the speakers and the monitor
        let mut played: Vec<Vec<i16>> = Vec::new();
        let (mut echo_only, mut mixed_in, mut mixed_kept) = (0.0, 0.0, 0.0);
        for n in 0..1000 {
            let r = noise(&mut seed);
            apm.process_render(&r);
            played.push(r);
            let echo = if n >= delay {
                played[n - delay].clone()
            } else {
                vec![0; FRAME_SAMPLES]
            };
            // Last 2 s: the monitor carries the echo plus a 1 kHz tone of its own.
            let tone: Vec<i16> = (0..FRAME_SAMPLES)
                .map(|i| {
                    let t = (n * FRAME_SAMPLES + i) as f64 / 48_000.0;
                    (t * 1000.0 * std::f64::consts::TAU)
                        .sin()
                        .mul_add(3000.0, 0.0) as i16
                })
                .collect();
            let with_tone = n >= 800;
            let mut cap: Vec<i16> = echo
                .iter()
                .zip(&tone)
                .map(|(e, t)| e.saturating_add(if with_tone { *t } else { 0 }))
                .collect();
            let before = power(&cap);
            apm.process_capture(&mut cap);
            if (700..800).contains(&n) {
                echo_only += power(&cap) / power(&echo).max(1.0);
            }
            if with_tone {
                mixed_in += before;
                mixed_kept += power(&cap);
            }
        }
        // 100 frames: the echo is down by 10 dB or more once it converged.
        assert!(echo_only / 100.0 < 0.1, "echo left {}", echo_only / 100.0);
        // The tone (about half the power of the mix) is mostly still there.
        assert!(mixed_kept > mixed_in * 0.1, "{mixed_kept} of {mixed_in}");
    }
}
