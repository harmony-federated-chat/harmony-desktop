// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Audio playout: a jitter buffer per sender, mixed into the speakers' 10 ms pulls. A sender
//! starts playing once 40 ms are buffered; a backlog over 200 ms is cut back to 60 ms (late
//! audio is worse than a skip).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use crate::frame::FRAME_SAMPLES;

const START: usize = FRAME_SAMPLES * 4;
const MAX: usize = FRAME_SAMPLES * 20;
const TRIM_TO: usize = FRAME_SAMPLES * 6;

#[derive(Default)]
struct Queue {
    buf: VecDeque<i16>,
    playing: bool,
}

/// The mixer of every sender's decoded audio.
#[derive(Default)]
pub(crate) struct Playout {
    queues: Mutex<HashMap<String, Queue>>,
}

impl Playout {
    /// Decoded audio of `track` (`audio` or `screen_audio`) of `source`: each has a buffer of
    /// its own, since two streams of one sender run on separate clocks.
    pub(crate) fn push(&self, source: &str, track: &str, samples: &[i16]) {
        let mut queues = self.queues.lock().unwrap();
        let q = queues.entry(format!("{source}/{track}")).or_default();
        q.buf.extend(samples.iter().copied());
        if q.buf.len() > MAX {
            let cut = q.buf.len() - TRIM_TO;
            q.buf.drain(..cut);
        }
    }

    /// Mixes the next 10 ms of every sender into `out`.
    pub(crate) fn pull(&self, out: &mut [i16]) {
        out.fill(0);
        let mut queues = self.queues.lock().unwrap();
        for q in queues.values_mut() {
            if !q.playing {
                if q.buf.len() < START {
                    continue;
                }
                q.playing = true;
            }
            for o in out.iter_mut() {
                let Some(s) = q.buf.pop_front() else {
                    // Ran dry: wait for a new start buffer.
                    q.playing = false;
                    break;
                };
                *o = o.saturating_add(s);
            }
        }
    }
}

/// RMS of `samples`, 0.0 to 1.0.
pub(crate) fn level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let rms = ((sum / samples.len() as f64).sqrt() / 32768.0) as f32;
    rms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sender_s_two_audio_tracks_have_buffers_of_their_own() {
        let p = Playout::default();
        // Voice (value 100) and screen audio (value 7) of one sender, 60 ms each.
        p.push("conn", "audio", &[100; FRAME_SAMPLES * 6]);
        p.push("conn", "screen_audio", &[7; FRAME_SAMPLES * 6]);
        let mut out = vec![0i16; FRAME_SAMPLES];
        p.pull(&mut out);
        // Mixed, not queued behind each other.
        assert!(out.iter().all(|&s| s == 107), "{:?}", &out[..4]);
        p.pull(&mut out);
        assert!(out.iter().all(|&s| s == 107));
    }
}
