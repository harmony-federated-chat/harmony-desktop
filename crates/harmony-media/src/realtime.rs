// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Keeps the audio backends' realtime callbacks light. A callback that takes a contended mutex
//! (the driver holds the `Rtc` lock for whole polls), runs echo cancellation, Opus or SFrame
//! makes the device overrun or underrun, which is heard as crackles. So the callbacks here only
//! hand over: captured frames go to a worker thread, and the speakers' audio is rendered
//! ahead by a worker and picked up from a queue.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use crate::backend::{AudioSink, AudioSource};
use crate::frame::{AudioFrame, FRAME_SAMPLES};

/// Frames a capture callback may have waiting for the worker (640 ms); beyond that, newer frames
/// are dropped rather than blocking the callback.
const CAPTURE_QUEUE: usize = 64;

/// A sink for the backend whose callback only enqueues; `work` runs each frame on a thread of
/// its own (which ends with the sink).
pub(crate) fn offload_capture(mut work: impl FnMut(AudioFrame) + Send + 'static) -> AudioSink {
    let (tx, rx) = mpsc::sync_channel::<AudioFrame>(CAPTURE_QUEUE);
    let spawned = std::thread::Builder::new()
        .name("harmony-capture".into())
        .spawn(move || {
            while let Ok(frame) = rx.recv() {
                work(frame);
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("capture worker: {e}");
    }
    Arc::new(move |frame| {
        let _ = tx.try_send(frame);
    })
}

/// Most frames the playout pipeline may hold (640 ms), whatever the device asks.
const MAX_FRAMES: usize = 64;

/// The rendering half of [`render_ahead`]: hands frames to the callback and takes them back.
struct Renderer<R> {
    render: R,
    free: mpsc::Receiver<Vec<i16>>,
    done: mpsc::SyncSender<Vec<i16>>,
    /// Samples the callback asked for last (its period).
    period: Arc<AtomicUsize>,
    /// Frames in circulation (rendered, being played, or waiting to be rendered).
    circulating: usize,
    lead: usize,
}

impl<R: FnMut(&mut [i16])> Renderer<R> {
    /// Frames to keep ahead: a device period's worth plus the lead (one frame is the one being
    /// played).
    fn target(&self) -> usize {
        let period = self.period.load(Ordering::Relaxed).max(1);
        (period.div_ceil(FRAME_SAMPLES) + self.lead - 1).clamp(1, MAX_FRAMES)
    }

    fn render_one(&mut self, mut buf: Vec<i16>) -> bool {
        buf.resize(FRAME_SAMPLES, 0);
        (self.render)(&mut buf);
        self.done.send(buf).is_ok()
    }

    /// Renders the frames the callback gave back, and as many more as the pipeline is short of
    /// (the period grew); drops the surplus (the period shrank), so latency follows the
    /// device. `wait`: block for a returned frame. False once the callback is gone.
    fn step(&mut self, wait: bool) -> bool {
        let buf = if wait {
            match self.free.recv() {
                Ok(b) => Some(b),
                Err(_) => return false,
            }
        } else {
            match self.free.try_recv() {
                Ok(b) => Some(b),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => return false,
            }
        };
        self.recycle(buf)
    }

    fn recycle(&mut self, buf: Option<Vec<i16>>) -> bool {
        let target = self.target();
        match buf {
            Some(b) if self.circulating > target => {
                drop(b);
                self.circulating -= 1;
            }
            Some(b) => {
                if !self.render_one(b) {
                    return false;
                }
            }
            None => {}
        }
        while self.circulating < target {
            self.circulating += 1;
            if !self.render_one(Vec::with_capacity(FRAME_SAMPLES)) {
                return false;
            }
        }
        true
    }

    /// Everything the callback has given back so far (tests step the worker by hand).
    #[cfg(test)]
    fn drain(&mut self) {
        while let Ok(b) = self.free.try_recv() {
            self.recycle(Some(b));
        }
        self.recycle(None);
    }
}

/// The speaker callback's state: the frame being played and how much of it is gone.
struct Playing {
    cur: Vec<i16>,
    pos: usize,
}

fn render_pipeline<R: FnMut(&mut [i16]) + Send + 'static>(
    render: R,
    lead: usize,
) -> (AudioSource, Renderer<R>) {
    let (free_tx, free) = mpsc::sync_channel::<Vec<i16>>(MAX_FRAMES + 1);
    let (done, done_rx) = mpsc::sync_channel::<Vec<i16>>(MAX_FRAMES + 1);
    let period = Arc::new(AtomicUsize::new(FRAME_SAMPLES));
    let renderer = Renderer {
        render,
        free,
        done,
        period: period.clone(),
        circulating: 0,
        lead: lead.max(1),
    };
    // Only the backend's one callback thread uses these: the locks are never contended, and the
    // callback allocates and frees nothing (frames travel in preallocated channels and come
    // back to the worker, which also drops the surplus).
    let playing = Mutex::new(Playing {
        cur: Vec::new(),
        pos: 0,
    });
    let done_rx = Mutex::new(done_rx);
    let source: AudioSource = Arc::new(move |buf: &mut [i16]| {
        period.store(buf.len(), Ordering::Relaxed);
        let (Ok(mut p), Ok(rx)) = (playing.lock(), done_rx.lock()) else {
            buf.fill(0);
            return;
        };
        let mut filled = 0;
        while filled < buf.len() {
            if p.pos >= p.cur.len() {
                if !p.cur.is_empty() {
                    let _ = free_tx.try_send(std::mem::take(&mut p.cur));
                }
                match rx.try_recv() {
                    Ok(next) => {
                        p.cur = next;
                        p.pos = 0;
                    }
                    Err(_) => break,
                }
            }
            let n = (buf.len() - filled).min(p.cur.len() - p.pos);
            buf[filled..filled + n].copy_from_slice(&p.cur[p.pos..p.pos + n]);
            p.pos += n;
            filled += n;
        }
        // Nothing more is ready: silence for the rest, never an older frame again.
        buf[filled..].fill(0);
        if p.pos >= p.cur.len() && !p.cur.is_empty() {
            let _ = free_tx.try_send(std::mem::take(&mut p.cur));
        }
    });
    (source, renderer)
}

/// A source for the backend whose callback never renders: a worker thread renders frames
/// ahead, enough for the device's period plus `lead - 1` frames (the period is how much the
/// callback asks for: 10 ms for the fake device, the whole buffer for a real one), and the
/// callback copies finished ones, silence where none is ready. The queue never holds more than
/// that, and shrinks again when the device's period does.
pub(crate) fn render_ahead(
    render: impl FnMut(&mut [i16]) + Send + 'static,
    lead: usize,
) -> AudioSource {
    let (source, mut renderer) = render_pipeline(render, lead);
    // The first frames, before the callback has asked for anything.
    renderer.step(false);
    let spawned = std::thread::Builder::new()
        .name("harmony-playout".into())
        .spawn(move || while renderer.step(true) {});
    if let Err(e) = spawned {
        tracing::warn!("playout worker: {e}");
    }
    source
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Ends the worker (and says so) when the sink and its closure are dropped.
    struct Finished(mpsc::Sender<()>);
    impl Drop for Finished {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    #[test]
    fn the_capture_callback_only_enqueues() {
        let gate = Arc::new(Mutex::new(()));
        let seen = Arc::new(Mutex::new(Vec::<i16>::new()));
        let (end_tx, end) = mpsc::channel();
        let (g, s) = (gate.clone(), seen.clone());
        let finished = Finished(end_tx);
        let sink = offload_capture(move |f| {
            let _keep = &finished;
            // The work blocks on a lock the test holds, like the `Rtc` lock under a poll.
            let _g = g.lock().unwrap();
            s.lock().unwrap().push(f.samples[0]);
        });
        let held = gate.lock().unwrap();
        // If the callback ever blocked, this loop would hang (the worker waits for `held`).
        for i in 0..200 {
            sink(AudioFrame {
                samples: vec![i; FRAME_SAMPLES],
            });
        }
        drop(held);
        drop(sink);
        // The worker ends once it has done everything that was queued.
        end.recv_timeout(Duration::from_secs(10)).unwrap();
        let seen = seen.lock().unwrap();
        // The queue is bounded: newer frames beyond it were dropped, the rest are in order.
        assert!(
            seen.len() >= CAPTURE_QUEUE && seen.len() < 200,
            "{}",
            seen.len()
        );
        assert!(seen.windows(2).all(|w| w[0] < w[1]));
    }

    /// A pipeline whose worker the test steps by hand (`drain`); the counter is how many frames
    /// were rendered.
    fn stepped(lead: usize) -> (AudioSource, impl FnMut(), Arc<Mutex<i16>>) {
        let n = Arc::new(Mutex::new(0i16));
        let counter = n.clone();
        let (source, mut renderer) = render_pipeline(
            move |buf: &mut [i16]| {
                let mut n = counter.lock().unwrap();
                *n += 1;
                buf.fill(*n);
            },
            lead,
        );
        renderer.drain();
        (source, move || renderer.drain(), n)
    }

    #[test]
    fn the_speaker_callback_takes_what_a_worker_rendered() {
        let (source, mut work, _) = stepped(2);
        let mut buf = vec![0i16; FRAME_SAMPLES];
        let mut got = Vec::new();
        for _ in 0..5 {
            source(&mut buf);
            got.push(buf[0]);
            work();
        }
        assert_eq!(got, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn the_speaker_callback_does_not_wait_for_a_slow_renderer() {
        // The worker never runs: the callback returns silence at once (it would hang if it
        // waited).
        let (source, _work, _) = stepped(2);
        let mut buf = vec![1i16; FRAME_SAMPLES];
        source(&mut buf);
        source(&mut buf);
        source(&mut buf);
        assert!(
            buf.iter().all(|&s| s == 0),
            "silence once what was rendered ahead is used up"
        );
    }

    /// Plays `callbacks` device periods of `period` samples; the worker runs between them.
    /// Returns the callbacks' output and, after each, how many frames were rendered ahead.
    fn play(
        source: &AudioSource,
        work: &mut impl FnMut(),
        rendered: &Arc<Mutex<i16>>,
        period: usize,
        callbacks: usize,
        played: &mut usize,
    ) -> (Vec<Vec<i16>>, Vec<usize>) {
        let mut out = Vec::new();
        let mut ahead = Vec::new();
        for _ in 0..callbacks {
            let mut buf = vec![0i16; period];
            source(&mut buf);
            // Only what was really played (an underrun is silence, which is not counted).
            *played += buf.iter().filter(|&&s| s != 0).count();
            out.push(buf);
            work();
            let r = usize::try_from(*rendered.lock().unwrap()).unwrap() * FRAME_SAMPLES;
            ahead.push((r - *played) / FRAME_SAMPLES);
        }
        (out, ahead)
    }

    #[test]
    fn a_device_period_of_60_ms_neither_underruns_nor_ratchets_latency_up() {
        let (source, mut work, n) = stepped(2);
        let period = 6 * FRAME_SAMPLES;
        let mut played = 0;
        // The first callback finds only what was rendered before the period was known.
        let _ = play(&source, &mut work, &n, period, 2, &mut played);
        let (out, ahead) = play(&source, &mut work, &n, period, 50, &mut played);
        let flat: Vec<i16> = out.concat();
        assert!(flat.iter().all(|&s| s != 0), "no underrun after warm-up");
        assert!(
            flat.windows(2).all(|w| w[1] - w[0] <= 1 && w[1] >= w[0]),
            "frames in order, none skipped or repeated within the run"
        );
        // Bounded: a period plus the lead, and the same at the end as at the start.
        assert!(ahead.iter().all(|&a| a <= 7), "{ahead:?}");
        assert_eq!(ahead[0], ahead[49]);
    }

    #[test]
    fn latency_shrinks_when_the_period_does() {
        let (source, mut work, n) = stepped(2);
        let mut played = 0;
        let _ = play(&source, &mut work, &n, 6 * FRAME_SAMPLES, 10, &mut played);
        let (_, big) = play(&source, &mut work, &n, 6 * FRAME_SAMPLES, 5, &mut played);
        assert!(big.iter().all(|&a| a >= 5), "{big:?}");
        let (out, small) = play(&source, &mut work, &n, FRAME_SAMPLES, 60, &mut played);
        assert!(*small.last().unwrap() <= 2, "{small:?}");
        assert!(out.concat().iter().all(|&s| s != 0), "no underrun");
    }

    #[test]
    fn an_underrun_is_silence_then_the_stream_goes_on_in_order() {
        let (source, mut work, _) = stepped(2);
        let mut buf = vec![0i16; 3 * FRAME_SAMPLES];
        source(&mut buf);
        // Two frames were ready; the third is silence.
        assert_eq!(buf[0], 1);
        assert_eq!(buf[FRAME_SAMPLES], 2);
        assert!(buf[2 * FRAME_SAMPLES..].iter().all(|&s| s == 0));
        work();
        source(&mut buf);
        assert_eq!(buf[0], 3, "the next frame, none repeated");
    }
}
