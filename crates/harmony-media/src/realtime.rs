// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Keeps the audio backends' realtime callbacks light. A callback that takes a contended mutex
//! (the driver holds the `Rtc` lock for whole polls), runs echo cancellation, Opus or SFrame
//! makes the device overrun or underrun, which is heard as crackles. So the callbacks here only
//! hand over: captured frames go to a worker thread, and the speakers' audio is rendered
//! ahead by a worker and picked up from a queue.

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

/// A source for the backend whose callback never renders: a worker thread calls `render`
/// for each buffer asked for, `lead` buffers ahead, and the callback takes the finished one
/// (silence when it is not ready yet or has another length).
pub(crate) fn render_ahead(
    mut render: impl FnMut(&mut [i16]) + Send + 'static,
    lead: usize,
) -> AudioSource {
    let (want_tx, want_rx) = mpsc::channel::<usize>();
    let (done_tx, done_rx) = mpsc::sync_channel::<Vec<i16>>(lead + 2);
    let spawned = std::thread::Builder::new()
        .name("harmony-playout".into())
        .spawn(move || {
            while let Ok(len) = want_rx.recv() {
                let mut buf = vec![0i16; len];
                render(&mut buf);
                if done_tx.send(buf).is_err() {
                    break;
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("playout worker: {e}");
    }
    for _ in 0..lead {
        let _ = want_tx.send(FRAME_SAMPLES);
    }
    // Only the backend's one callback thread uses it: the lock is never contended.
    let done = Mutex::new(done_rx);
    Arc::new(move |buf: &mut [i16]| {
        let _ = want_tx.send(buf.len());
        match done.lock().map(|d| d.try_recv()) {
            Ok(Ok(ready)) if ready.len() == buf.len() => buf.copy_from_slice(&ready),
            _ => buf.fill(0),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn the_capture_callback_only_enqueues() {
        let gate = Arc::new(Mutex::new(()));
        let seen = Arc::new(Mutex::new(Vec::<i16>::new()));
        let (g, s) = (gate.clone(), seen.clone());
        let sink = offload_capture(move |f| {
            // The work blocks on a lock the test holds, like the `Rtc` lock under a poll.
            let _g = g.lock().unwrap();
            s.lock().unwrap().push(f.samples[0]);
        });
        let held = gate.lock().unwrap();
        let t = Instant::now();
        for i in 0..200 {
            sink(AudioFrame {
                samples: vec![i; FRAME_SAMPLES],
            });
        }
        assert!(
            t.elapsed() < Duration::from_millis(200),
            "the callback blocked"
        );
        drop(held);
        std::thread::sleep(Duration::from_millis(300));
        let seen = seen.lock().unwrap();
        // The queue is bounded: newer frames beyond it were dropped, the rest are in order.
        assert!(
            seen.len() >= CAPTURE_QUEUE && seen.len() < 200,
            "{}",
            seen.len()
        );
        assert!(seen.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn the_speaker_callback_takes_what_a_worker_rendered() {
        let n = Arc::new(Mutex::new(0i16));
        let source = render_ahead(
            {
                let n = n.clone();
                move |buf| {
                    let mut n = n.lock().unwrap();
                    *n += 1;
                    buf.fill(*n);
                }
            },
            2,
        );
        std::thread::sleep(Duration::from_millis(100));
        let mut buf = vec![0i16; FRAME_SAMPLES];
        let mut got = Vec::new();
        for _ in 0..5 {
            source(&mut buf);
            got.push(buf[0]);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(got, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn the_speaker_callback_does_not_wait_for_a_slow_renderer() {
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let source = render_ahead(
            {
                let g = gate.clone();
                move |buf| {
                    let _g = g.lock().unwrap();
                    buf.fill(7);
                }
            },
            2,
        );
        let mut buf = vec![1i16; FRAME_SAMPLES];
        let t = Instant::now();
        source(&mut buf);
        assert!(t.elapsed() < Duration::from_millis(50));
        assert!(
            buf.iter().all(|&s| s == 0),
            "silence while nothing is ready"
        );
        drop(held);
    }
}
