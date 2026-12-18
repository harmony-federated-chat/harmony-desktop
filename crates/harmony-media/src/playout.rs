// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Audio playout: a jitter buffer per sender and track, mixed into the speakers' 10 ms pulls.
//!
//! The delay is adaptive: a buffer starts playing once it holds its target (at least 40 ms),
//! and the target follows how late packets arrive (the peak lateness against the earliest
//! arrival, held and decayed slowly) and rises when the buffer runs dry. A backlog far over the
//! target is cut back (late audio is worse than a skip). Lateness is measured against the RTP
//! clock, so a sender's pause (a mute) is not lateness; after a long silence the timing starts
//! afresh (a sender whose clock stands still while muted looks the same).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

use crate::backend::MediaError;
use crate::codec::AudioDecoder;
use crate::frame::FRAME_SAMPLES;

/// The shortest delay, in samples (40 ms).
const START: usize = FRAME_SAMPLES * 4;
/// The longest target delay (160 ms).
const MAX_TARGET_MS: f64 = 160.0;
const START_MS: f64 = 40.0;
/// A backlog this far over the target is cut back to the target plus [`KEEP`].
const SLACK: usize = FRAME_SAMPLES * 16;
const KEEP: usize = FRAME_SAMPLES * 2;
/// How fast the remembered jitter fades, per received packet.
const DECAY_MS: f64 = 0.2;
/// How fast the earliest arrival (the zero of lateness) follows a drifting sender clock.
const DRIFT_MS: f64 = 0.02;
/// What a buffer running dry adds to the target.
const UNDERRUN_MS: f64 = 20.0;
/// A buffer that received nothing for this long is dropped.
const IDLE: std::time::Duration = std::time::Duration::from_secs(60);
/// No packet for this long: the sender paused, and the timing starts again with the next one.
const PAUSE: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Default)]
struct Queue {
    buf: VecDeque<i16>,
    playing: bool,
    /// When the first packet of this run arrived, and when the last one did.
    first: Option<Instant>,
    last: Option<Instant>,
    /// The RTP time of the first packet of this run (ms), and the audio counted so far (ms), for
    /// a source without RTP time.
    first_rtp: Option<f64>,
    counted_ms: f64,
    /// The smallest transit (arrival minus media time) so far.
    base_ms: f64,
    /// The jitter the target covers (ms over [`START_MS`]).
    peak_ms: f64,
}

impl Queue {
    fn target(&self) -> usize {
        let ms = (START_MS + self.peak_ms).min(MAX_TARGET_MS);
        // Whole 10 ms steps.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let steps = (ms / 10.0).ceil() as usize;
        (steps * FRAME_SAMPLES).max(START)
    }

    /// Starts the timing over (after a pause or a jump of the sender's clock).
    fn restart(&mut self) {
        self.first = None;
        self.first_rtp = None;
        self.counted_ms = 0.0;
        self.peak_ms = 0.0;
    }

    /// Arrival minus media time of a packet since this run began (ms).
    fn transit(&mut self, now: Instant, rtp_ms: Option<f64>) -> f64 {
        let first = *self.first.get_or_insert(now);
        let media_ms = match rtp_ms {
            Some(t) => t - *self.first_rtp.get_or_insert(t),
            None => self.counted_ms,
        };
        now.saturating_duration_since(first).as_secs_f64() * 1000.0 - media_ms
    }

    /// Notes the arrival of `n` samples at `now`; `rtp_ms` is the packet's RTP time (ms), or
    /// `None` to count the samples received.
    fn arrived(&mut self, now: Instant, n: usize, rtp_ms: Option<f64>) {
        if self
            .last
            .is_some_and(|l| now.saturating_duration_since(l) >= PAUSE)
        {
            self.restart();
        }
        self.last = Some(now);
        let mut fresh = self.first.is_none();
        let mut transit = self.transit(now, rtp_ms);
        // The sender's RTP clock jumped (a restart): that is no lateness, time starts again.
        if !fresh && (transit - self.base_ms).abs() >= PAUSE.as_secs_f64() * 1000.0 {
            self.restart();
            fresh = true;
            transit = self.transit(now, rtp_ms);
        }
        if fresh {
            self.base_ms = transit;
        }
        self.base_ms = (self.base_ms + DRIFT_MS).min(transit);
        let late = transit - self.base_ms;
        self.peak_ms = (self.peak_ms - DECAY_MS).max(late).max(0.0);
        #[allow(clippy::cast_precision_loss)]
        {
            self.counted_ms += n as f64 * 1000.0 / 48_000.0;
        }
    }
}

/// The mixer of every sender's decoded audio.
#[derive(Default)]
pub(crate) struct Playout {
    queues: Mutex<HashMap<String, Queue>>,
    /// The volume of each sender's `screen_audio` (absent: 1.0).
    screen_gain: Mutex<HashMap<String, f32>>,
}

impl Playout {
    /// Decoded audio of `track` (`audio` or `screen_audio`) of `source`: each has a buffer of
    /// its own, since two streams of one sender run on separate clocks.
    /// `rtp_ms` is the RTP time of the packet's first sample in ms (`None`: count the samples).
    pub(crate) fn push(&self, source: &str, track: &str, samples: &[i16], rtp_ms: Option<f64>) {
        self.push_at(source, track, samples, Instant::now(), rtp_ms);
    }

    /// [`push`](Self::push) for a packet that arrived at `now`.
    pub(crate) fn push_at(
        &self,
        source: &str,
        track: &str,
        samples: &[i16],
        now: Instant,
        rtp_ms: Option<f64>,
    ) {
        let mut queues = self.queues.lock().unwrap();
        let q = queues.entry(format!("{source}/{track}")).or_default();
        q.arrived(now, samples.len(), rtp_ms);
        q.buf.extend(samples.iter().copied());
        let limit = q.target() + SLACK;
        if q.buf.len() > limit {
            let cut = q.buf.len() - (q.target() + KEEP);
            q.buf.drain(..cut);
        }
    }

    /// Forgets the buffers that received nothing for a minute (a sender that left or stopped
    /// its screen audio; every new mid would otherwise leave one behind).
    pub(crate) fn drop_idle(&self, now: Instant) {
        self.queues.lock().unwrap().retain(|_, q| {
            q.last
                .is_none_or(|l| now.saturating_duration_since(l) < IDLE)
        });
    }

    /// The delay the buffer of `source`'s `track` aims for now (ms).
    #[cfg(test)]
    pub(crate) fn target_ms(&self, source: &str, track: &str) -> u64 {
        let queues = self.queues.lock().unwrap();
        queues
            .get(&format!("{source}/{track}"))
            .map_or(0, |q| (q.target() / 48) as u64)
    }

    /// Sets the volume (0.0 mute to 1.0 full) of what `source`'s screen share plays; the voice
    /// is not touched.
    pub(crate) fn set_screen_gain(&self, source: &str, gain: f32) {
        self.screen_gain
            .lock()
            .unwrap()
            .insert(source.to_owned(), gain.clamp(0.0, 1.0));
    }

    /// Mixes the next 10 ms of every sender into `out`.
    pub(crate) fn pull(&self, out: &mut [i16]) {
        out.fill(0);
        let gains = self.screen_gain.lock().unwrap().clone();
        let mut queues = self.queues.lock().unwrap();
        for (key, q) in queues.iter_mut() {
            let gain = key
                .strip_suffix("/screen_audio")
                .and_then(|source| gains.get(source))
                .copied();
            if !q.playing {
                if q.buf.len() < q.target() {
                    continue;
                }
                q.playing = true;
            }
            for o in out.iter_mut() {
                let Some(s) = q.buf.pop_front() else {
                    // Ran dry: wait for a new, longer start buffer.
                    q.playing = false;
                    q.peak_ms = (q.peak_ms + UNDERRUN_MS).min(MAX_TARGET_MS - START_MS);
                    break;
                };
                let s = gain.map_or(s, |g| {
                    #[allow(clippy::cast_possible_truncation)]
                    let v = (f32::from(s) * g) as i16;
                    v
                });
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

/// Decodes `packet` after `lost` packets that never arrived (by sequence number): Opus's packet
/// loss concealment for all but the last of them, whose audio the in-band FEC data in `packet`
/// rebuilds. At most [`MAX_CONCEALED`] packets are concealed, the oldest ones; the rest of a long
/// gap is left as it is (a long outage is better skipped than extrapolated).
pub(crate) fn decode_after_loss(
    dec: &mut dyn AudioDecoder,
    packet: &[u8],
    lost: u64,
) -> Result<Vec<i16>, MediaError> {
    let mut pcm = Vec::new();
    let concealed = lost.min(MAX_CONCEALED);
    for _ in 1..concealed {
        if let Ok(p) = dec.decode(None, false) {
            pcm.extend(p);
        }
    }
    if concealed > 0
        && let Ok(p) = dec.decode(Some(packet), true)
    {
        // In-band FEC: the packet before this one, rebuilt from it.
        pcm.extend(p);
    }
    pcm.extend(dec.decode(Some(packet), false)?);
    Ok(pcm)
}

/// The most lost packets concealed by Opus's PLC (100 ms of 20 ms packets).
const MAX_CONCEALED: u64 = 5;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn frame20() -> Vec<i16> {
        vec![100; FRAME_SAMPLES * 2]
    }

    /// Pushes 20 ms frames of one sender, frame `k` arriving `20 k + late(k)` ms after `t0`.
    #[allow(clippy::cast_precision_loss)]
    fn feed(p: &Playout, t0: Instant, from: u64, to: u64, late: impl Fn(u64) -> u64) {
        for k in from..to {
            p.push_at(
                "c",
                "audio",
                &frame20(),
                t0 + Duration::from_millis(20 * k + late(k)),
                Some(20.0 * k as f64),
            );
        }
    }

    #[test]
    fn a_steady_stream_keeps_the_shortest_delay() {
        let p = Playout::default();
        feed(&p, Instant::now(), 0, 100, |_| 0);
        assert_eq!(p.target_ms("c", "audio"), 40);
    }

    #[test]
    fn jitter_raises_the_delay_and_a_calm_stream_lowers_it_again() {
        let p = Playout::default();
        let t0 = Instant::now();
        // Every fifth packet is 80 ms late.
        feed(&p, t0, 0, 50, |k| if k % 5 == 4 { 80 } else { 0 });
        let high = p.target_ms("c", "audio");
        assert!((100..=160).contains(&high), "{high}");
        feed(&p, t0, 50, 700, |_| 0);
        let low = p.target_ms("c", "audio");
        assert!(low <= 60, "{low}");
    }

    #[test]
    fn a_pause_of_the_sender_is_not_lateness() {
        let p = Playout::default();
        let t0 = Instant::now();
        feed(&p, t0, 0, 50, |_| 0);
        // Muted for 10 s: nothing arrives, then the voice goes on.
        feed(&p, t0, 550, 700, |_| 0);
        assert_eq!(p.target_ms("c", "audio"), 40);
    }

    #[test]
    fn a_sender_pause_under_a_second_is_not_lateness_on_the_rtp_clock() {
        let p = Playout::default();
        let t0 = Instant::now();
        feed(&p, t0, 0, 50, |_| 0);
        // 500 ms of silence (less than the restart pause): the RTP clock moved with the wall
        // clock, so the first packet after it is on time.
        feed(&p, t0, 75, 200, |_| 0);
        assert_eq!(p.target_ms("c", "audio"), 40);
    }

    #[test]
    fn a_jump_of_the_senders_rtp_clock_is_not_lateness() {
        for jump in [5_000.0, -5_000.0] {
            let p = Playout::default();
            let t0 = Instant::now();
            #[allow(clippy::cast_precision_loss)]
            for k in 0..150_u64 {
                let rtp = 20.0 * k as f64 + if k >= 50 { jump } else { 0.0 } + 10_000.0;
                p.push_at(
                    "c",
                    "audio",
                    &frame20(),
                    t0 + Duration::from_millis(20 * k),
                    Some(rtp),
                );
            }
            assert_eq!(p.target_ms("c", "audio"), 40, "jump {jump}");
        }
    }

    #[test]
    fn a_sender_whose_clock_stands_still_while_muted_is_not_late_either() {
        let p = Playout::default();
        let t0 = Instant::now();
        let at = |k: u64| t0 + Duration::from_millis(20 * k);
        // No RTP time: the audio received is the clock, and the mute leaves a 10 s hole.
        for k in (0..50).chain(550..700) {
            p.push_at("c", "audio", &frame20(), at(k), None);
        }
        assert_eq!(p.target_ms("c", "audio"), 40);
    }

    #[test]
    fn a_buffer_nobody_feeds_any_more_is_dropped() {
        let p = Playout::default();
        let t0 = Instant::now();
        p.push_at("gone", "audio", &frame20(), t0, None);
        p.push_at(
            "here",
            "audio",
            &frame20(),
            t0 + Duration::from_secs(50),
            None,
        );
        p.drop_idle(t0 + Duration::from_secs(70));
        assert_eq!(p.target_ms("gone", "audio"), 0);
        assert_eq!(p.target_ms("here", "audio"), 40);
    }

    #[test]
    fn running_dry_raises_the_delay() {
        let p = Playout::default();
        feed(&p, Instant::now(), 0, 3, |_| 0);
        let mut out = vec![0i16; FRAME_SAMPLES];
        // 60 ms buffered, 40 ms needed to start: plays, then runs dry.
        for _ in 0..8 {
            p.pull(&mut out);
        }
        assert!(
            p.target_ms("c", "audio") >= 60,
            "{}",
            p.target_ms("c", "audio")
        );
    }

    #[test]
    fn screen_audio_has_a_gain_per_sender_and_the_voice_is_left_alone() {
        let p = Playout::default();
        let t0 = Instant::now();
        for _ in 0..6 {
            p.push_at("s", "screen_audio", &[1000; FRAME_SAMPLES * 2], t0, None);
            p.push_at("s", "audio", &[200; FRAME_SAMPLES * 2], t0, None);
        }
        p.set_screen_gain("s", 0.5);
        let mut out = vec![0i16; FRAME_SAMPLES];
        p.pull(&mut out);
        assert!(out.iter().all(|&s| s == 500 + 200), "{:?}", &out[..4]);
        p.set_screen_gain("s", 0.0);
        p.pull(&mut out);
        assert!(out.iter().all(|&s| s == 200), "{:?}", &out[..4]);
        p.set_screen_gain("s", 1.0);
        p.pull(&mut out);
        assert!(out.iter().all(|&s| s == 1200));
    }

    /// Records how it was called.
    #[derive(Default)]
    struct Spy(Vec<(bool, bool)>);

    impl AudioDecoder for Spy {
        fn decode(&mut self, packet: Option<&[u8]>, fec: bool) -> Result<Vec<i16>, MediaError> {
            self.0.push((packet.is_some(), fec));
            Ok(vec![1; FRAME_SAMPLES * 2])
        }
    }

    #[test]
    fn lost_packets_are_concealed_and_the_last_one_rebuilt_from_fec() {
        let mut dec = Spy::default();
        let pcm = decode_after_loss(&mut dec, b"p", 0).unwrap();
        assert_eq!((dec.0.as_slice(), pcm.len()), (&[(true, false)][..], 960));
        let mut dec = Spy::default();
        let pcm = decode_after_loss(&mut dec, b"p", 1).unwrap();
        assert_eq!(
            (dec.0.as_slice(), pcm.len()),
            (&[(true, true), (true, false)][..], 1920)
        );
        let mut dec = Spy::default();
        decode_after_loss(&mut dec, b"p", 3).unwrap();
        assert_eq!(
            dec.0,
            [(false, false), (false, false), (true, true), (true, false)]
        );
        let mut dec = Spy::default();
        decode_after_loss(&mut dec, b"p", 100).unwrap();
        // A long gap: no more than the allowed concealment, then the packet itself.
        assert_eq!(dec.0.len(), 1 + 1 + 5 - 1, "{:?}", dec.0);
        assert_eq!(dec.0.last(), Some(&(true, false)));
    }

    #[test]
    fn a_sender_s_two_audio_tracks_have_buffers_of_their_own() {
        let p = Playout::default();
        // Voice (value 100) and screen audio (value 7) of one sender, 60 ms each.
        p.push("conn", "audio", &[100; FRAME_SAMPLES * 6], None);
        p.push("conn", "screen_audio", &[7; FRAME_SAMPLES * 6], None);
        let mut out = vec![0i16; FRAME_SAMPLES];
        p.pull(&mut out);
        // Mixed, not queued behind each other.
        assert!(out.iter().all(|&s| s == 107), "{:?}", &out[..4]);
        p.pull(&mut out);
        assert!(out.iter().all(|&s| s == 107));
    }
}
