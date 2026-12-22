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
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// Counts starts and stops, so an open that finishes late knows whether it is still wanted.
    generation: u64,
    ringing: bool,
    on: Option<Stream>,
}

impl Ringer {
    pub fn new(audio: Arc<dyn AudioBackend>) -> Self {
        Self {
            audio,
            state: Arc::default(),
        }
    }

    /// Starts or stops the sound; starting twice is one ring. It plays on `device` (`None`: the
    /// system default). The device opens on another thread, so a slow audio server never holds
    /// the caller up; a stop that comes first drops the stream as soon as it is open.
    pub fn set(&self, ring: bool, device: Option<String>) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !ring {
            st.generation += 1;
            st.ringing = false;
            let stopped = st.on.take();
            drop(st);
            drop(stopped);
            return;
        }
        if st.ringing {
            return;
        }
        st.ringing = true;
        st.generation += 1;
        let generation = st.generation;
        drop(st);
        let (audio, shared) = (Arc::clone(&self.audio), Arc::clone(&self.state));
        std::thread::spawn(move || {
            let pos = Arc::new(AtomicU64::new(0));
            let source: harmony_media::AudioSource = Arc::new(move |buf: &mut [i16]| {
                let at = pos.fetch_add(buf.len() as u64, Ordering::Relaxed);
                for (i, s) in buf.iter_mut().enumerate() {
                    *s = sample(at + i as u64);
                }
            });
            // A saved speaker that is unplugged or off: the default one rings instead, or a
            // call would go unheard.
            let stream = match device.as_deref() {
                Some(d) => audio
                    .open_output(Some(d), Arc::clone(&source))
                    .or_else(|_| audio.open_output(None, source)),
                None => audio.open_output(None, source),
            }
            .ok();
            let mut cur = shared.lock().unwrap_or_else(PoisonError::into_inner);
            let stale = if cur.generation == generation {
                cur.on = stream;
                None
            } else {
                stream
            };
            drop(cur);
            drop(stale);
        });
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

    /// Opens outputs slowly and records the device it was asked for.
    struct Slow {
        delay: std::time::Duration,
        opened: Mutex<Vec<Option<String>>>,
        live: Arc<std::sync::atomic::AtomicUsize>,
        /// Refuses any named device (it is gone), like a real backend.
        refuse_named: bool,
    }

    impl AudioBackend for Slow {
        fn inputs(&self) -> Vec<harmony_media::Device> {
            vec![]
        }
        fn outputs(&self) -> Vec<harmony_media::Device> {
            vec![]
        }
        fn open_input(
            &self,
            _: Option<&str>,
            _: harmony_media::AudioSink,
        ) -> Result<Stream, harmony_media::MediaError> {
            unreachable!()
        }
        fn open_output(
            &self,
            device: Option<&str>,
            _: harmony_media::AudioSource,
        ) -> Result<Stream, harmony_media::MediaError> {
            std::thread::sleep(self.delay);
            if self.refuse_named && device.is_some() {
                return Err(harmony_media::MediaError::NoDevice("gone".into()));
            }
            self.opened.lock().unwrap().push(device.map(str::to_owned));
            self.live.fetch_add(1, Ordering::SeqCst);
            struct Guard(Arc<std::sync::atomic::AtomicUsize>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Ok(Stream::new(Guard(Arc::clone(&self.live))))
        }
    }

    fn wait_for(f: impl Fn() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out");
    }

    #[test]
    fn starting_does_not_wait_for_the_device_and_plays_on_the_chosen_one() {
        let b = Arc::new(Slow {
            delay: std::time::Duration::from_millis(300),
            opened: Mutex::default(),
            live: Arc::default(),
            refuse_named: false,
        });
        let r = Ringer::new(b.clone());
        let t = std::time::Instant::now();
        r.set(true, Some("spk".into()));
        assert!(
            t.elapsed() < std::time::Duration::from_millis(150),
            "blocked"
        );
        wait_for(|| b.live.load(Ordering::SeqCst) == 1);
        assert_eq!(*b.opened.lock().unwrap(), vec![Some("spk".to_owned())]);
        r.set(false, None);
        assert_eq!(b.live.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_stop_during_the_open_drops_the_stream_when_it_arrives() {
        let b = Arc::new(Slow {
            delay: std::time::Duration::from_millis(200),
            opened: Mutex::default(),
            live: Arc::default(),
            refuse_named: false,
        });
        let r = Ringer::new(b.clone());
        r.set(true, None);
        r.set(false, None);
        wait_for(|| !b.opened.lock().unwrap().is_empty());
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(
            b.live.load(Ordering::SeqCst),
            0,
            "a stopped ring stays silent"
        );
    }

    #[test]
    fn a_saved_speaker_that_is_gone_rings_on_the_default_one() {
        let b = Arc::new(Slow {
            delay: std::time::Duration::from_millis(10),
            opened: Mutex::default(),
            live: Arc::default(),
            refuse_named: true,
        });
        let r = Ringer::new(b.clone());
        r.set(true, Some("unplugged".into()));
        wait_for(|| b.live.load(Ordering::SeqCst) == 1);
        assert_eq!(*b.opened.lock().unwrap(), vec![None]);
        r.set(false, None);
        assert_eq!(b.live.load(Ordering::SeqCst), 0);
    }
}
