// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The checks every backend must pass (the fakes in this crate's tests; real devices in the
//! `media_check` example). Each panics with what failed.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::backend::{AudioBackend, BoxFuture, MediaError, Stream, VideoSink};
use crate::frame::{FRAME_SAMPLES, VideoFrame};

fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Capture from the default input: 10 ms frames of 480 samples arrive at about real time, and
/// none after the stream is dropped. Returns the captured samples (for a look at the level).
///
/// # Panics
///
/// When the backend breaks the contract.
#[must_use]
pub fn audio_input(backend: &dyn AudioBackend, secs: f64) -> Vec<i16> {
    let got = Arc::new(Mutex::new(Vec::<usize>::new()));
    let samples = Arc::new(Mutex::new(Vec::<i16>::new()));
    let (g, s) = (got.clone(), samples.clone());
    let start = Instant::now();
    let stream = backend
        .open_input(
            None,
            Arc::new(move |f| {
                g.lock().unwrap().push(f.samples.len());
                s.lock().unwrap().extend_from_slice(&f.samples);
            }),
        )
        .expect("the default input opens");
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let want = (secs * 100.0) as usize;
    wait_until(
        "input frames",
        Duration::from_secs_f64(secs * 3.0 + 2.0),
        || got.lock().unwrap().len() >= want,
    );
    let elapsed = start.elapsed().as_secs_f64();
    drop(stream);
    let n = got.lock().unwrap().len();
    assert!(
        got.lock().unwrap().iter().all(|&len| len == FRAME_SAMPLES),
        "every frame has {FRAME_SAMPLES} samples"
    );
    // About real time: not much faster than the clock (a backend that floods is broken).
    assert!(
        elapsed >= secs * 0.8,
        "{want} frames came in {elapsed:.2} s, faster than real time"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(got.lock().unwrap().len(), n, "no frames after the drop");
    samples.lock().unwrap().clone()
}

/// Playout on the default output: the source is asked for 480 samples at a time at about real
/// time, and not after the stream is dropped. `fill` gives the samples.
///
/// # Panics
///
/// When the backend breaks the contract.
pub fn audio_output(
    backend: &dyn AudioBackend,
    secs: f64,
    fill: impl Fn(&mut [i16]) + Send + Sync + 'static,
) {
    let calls = Arc::new(Mutex::new(Vec::<usize>::new()));
    let c = calls.clone();
    let start = Instant::now();
    let stream = backend
        .open_output(
            None,
            Arc::new(move |buf: &mut [i16]| {
                c.lock().unwrap().push(buf.len());
                fill(buf);
            }),
        )
        .expect("the default output opens");
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let want = (secs * 100.0) as usize;
    wait_until(
        "output pulls",
        Duration::from_secs_f64(secs * 3.0 + 2.0),
        || calls.lock().unwrap().len() >= want,
    );
    let elapsed = start.elapsed().as_secs_f64();
    drop(stream);
    let n = calls.lock().unwrap().len();
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|&len| len == FRAME_SAMPLES),
        "every pull is {FRAME_SAMPLES} samples"
    );
    assert!(elapsed >= secs * 0.8, "pulled faster than real time");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(calls.lock().unwrap().len(), n, "no pulls after the drop");
}

/// Video capture (camera or screen; `open` starts it with the given sink): at least `frames`
/// frames arrive, each a well-formed I420 frame, and none after the drop. Returns the last one.
///
/// # Panics
///
/// When the backend breaks the contract.
pub async fn video<'a>(
    open: impl FnOnce(VideoSink) -> BoxFuture<'a, Result<Stream, MediaError>>,
    frames: usize,
) -> VideoFrame {
    let got = Arc::new(Mutex::new(Vec::<VideoFrame>::new()));
    let g = got.clone();
    let stream = open(Arc::new(move |f| g.lock().unwrap().push(f)))
        .await
        .expect("capture starts");
    let end = Instant::now() + Duration::from_secs(20);
    while got.lock().unwrap().len() < frames {
        assert!(
            Instant::now() < end,
            "timed out waiting for {frames} frames"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(stream);
    let n = got.lock().unwrap().len();
    for f in got.lock().unwrap().iter() {
        assert!(f.width > 0 && f.height > 0, "a frame has a size");
        assert!(f.width % 2 == 0 && f.height % 2 == 0, "even sizes");
        let (w, h) = (f.width as usize, f.height as usize);
        assert_eq!(f.y.len(), w * h, "Y plane");
        assert_eq!(f.u.len(), w / 2 * (h / 2), "U plane");
        assert_eq!(f.v.len(), w / 2 * (h / 2), "V plane");
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(got.lock().unwrap().len(), n, "no frames after the drop");
    got.lock().unwrap().pop().unwrap()
}
