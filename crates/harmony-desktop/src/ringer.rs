// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The ring sound of an incoming call: a two-tone double ring with a pause, played on the default
//! speakers while a loud ring is on screen (the web's `voice/ringer.ts`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use harmony_media::{AudioBackend, Stream};

const RATE: u64 = 48_000;

/// One sample of the ring at `n` (48 kHz): two short bursts of two tones, then a pause, every
/// three seconds.
pub fn sample(n: u64) -> i16 {
    let t = (n % (3 * RATE)) as f64 / RATE as f64;
    let on = (0.0..0.4).contains(&t) || (0.6..1.0).contains(&t);
    if !on {
        return 0;
    }
    // A short fade at each end of a burst so it does not click.
    let edge = if t < 0.4 {
        t.min(0.4 - t)
    } else {
        (t - 0.6).min(1.0 - t)
    };
    let gain = (edge / 0.02).min(1.0);
    let tau = std::f64::consts::TAU;
    let v = f64::midpoint((tau * 440.0 * t).sin(), (tau * 480.0 * t).sin()) * gain * 0.25;
    (v * f64::from(i16::MAX)) as i16
}

/// Plays the ring while started.
pub struct Ringer {
    audio: Arc<dyn AudioBackend>,
    on: Mutex<Option<Stream>>,
}

impl Ringer {
    pub fn new(audio: Arc<dyn AudioBackend>) -> Self {
        Self {
            audio,
            on: Mutex::new(None),
        }
    }

    /// Starts or stops the sound; starting twice is one ring.
    pub fn set(&self, ring: bool) {
        let mut on = self.on.lock().unwrap_or_else(PoisonError::into_inner);
        if !ring {
            *on = None;
        } else if on.is_none() {
            let pos = Arc::new(AtomicU64::new(0));
            let source = Arc::new(move |buf: &mut [i16]| {
                let at = pos.fetch_add(buf.len() as u64, Ordering::Relaxed);
                for (i, s) in buf.iter_mut().enumerate() {
                    *s = sample(at + i as u64);
                }
            });
            *on = self.audio.open_output(None, source).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_is_a_double_burst_then_a_pause() {
        let loud = |from: f64, to: f64| {
            (((from * RATE as f64) as u64)..((to * RATE as f64) as u64))
                .any(|n| sample(n).abs() > 1000)
        };
        assert!(loud(0.05, 0.35) && loud(0.65, 0.95));
        assert!(!loud(0.45, 0.55) && !loud(1.1, 2.9));
        assert!(sample(0) == 0, "starts at zero, no click");
    }
}
