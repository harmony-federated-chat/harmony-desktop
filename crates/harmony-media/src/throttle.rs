// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Frame pacing that never loses the last change. A screen capture delivers frames only when
//! the picture changes, so a limiter that drops a frame that came too soon can drop the very
//! last one, and the others then see the picture one step before its final state until
//! something changes again (V1t3b, M5).
//!
//! - [`FrameLimiter`]: the schedule (the rate asked for; a little jitter is tolerated).
//! - [`FrameCell`]: a one-slot "newest frame" between a capture and the encoder thread. A new
//!   frame replaces one that still waits; the reader takes the newest when the next one is due,
//!   at most one frame interval after it came.
//! - [`Throttle`]: for a capture whose conversion is costly. A frame that arrives too soon is
//!   kept as it is (the capture copies the raw bytes, which is cheap) and converted and
//!   delivered by a thread when it is due, unless a newer one came first.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::frame::VideoFrame;

/// The frame rate asked for as a schedule: frames that arrive faster are not admitted, so the
/// encoder's rate control sees the rate it was told.
pub struct FrameLimiter {
    interval: Duration,
    /// When the next frame is due; one arriving up to half an interval early still counts, so a
    /// source at the nominal rate keeps all its frames whatever its jitter.
    next: Option<Instant>,
}

impl FrameLimiter {
    #[must_use]
    pub fn new(fps: u32) -> Self {
        Self {
            interval: Duration::from_secs(1) / fps.max(1),
            next: None,
        }
    }

    /// The earliest time a frame is admitted (`None`: any time).
    #[must_use]
    pub fn due_at(&self) -> Option<Instant> {
        self.next
            .map(|n| n.checked_sub(self.interval / 2).unwrap_or(n))
    }

    /// Whether a frame arriving at `now` would be admitted (the schedule does not move).
    #[must_use]
    pub fn admits(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now + self.interval / 2 >= next)
    }

    /// Whether a frame arriving at `now` is admitted (and, if so, the schedule moves on).
    pub fn admit(&mut self, now: Instant) -> bool {
        let Some(next) = self.next else {
            self.next = Some(now + self.interval);
            return true;
        };
        if now + self.interval / 2 < next {
            return false;
        }
        // The schedule advances by whole intervals (no drift); after a stall it starts over
        // instead of letting a burst through.
        let following = next + self.interval;
        self.next = Some(if now > following {
            now + self.interval
        } else {
            following
        });
        true
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The newest frame of a capture, for the encoder thread. The capture's callback only stores
/// into it (cheap, never blocks); pacing is the reader's.
#[derive(Default)]
pub struct FrameCell {
    slot: Mutex<Option<VideoFrame>>,
    changed: Condvar,
}

impl FrameCell {
    /// Stores `frame`, replacing one nobody took yet.
    pub fn put(&self, frame: VideoFrame) {
        *lock(&self.slot) = Some(frame);
        self.changed.notify_one();
    }

    /// The newest frame once `limiter` admits one, waiting at most `timeout` (`None`: no frame
    /// came, or it is not due yet).
    pub fn take(&self, limiter: &mut FrameLimiter, timeout: Duration) -> Option<VideoFrame> {
        let end = Instant::now() + timeout;
        let mut slot = lock(&self.slot);
        loop {
            let now = Instant::now();
            if slot.is_some() {
                let due = limiter.due_at().unwrap_or(now);
                if now >= due {
                    limiter.admit(now);
                    return slot.take();
                }
                if due >= end {
                    return None;
                }
                slot = self
                    .changed
                    .wait_timeout(slot, due - now)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            } else {
                if now >= end {
                    return None;
                }
                slot = self
                    .changed
                    .wait_timeout(slot, end - now)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        }
    }
}

struct Waiting<R> {
    limiter: FrameLimiter,
    /// The newest frame that came too soon, with its ticket.
    kept: Option<(Ticket, R)>,
    last_ticket: Ticket,
    stop: bool,
}

/// The arrival number of a frame: of two frames, the one with the higher ticket is the newer, and
/// the older never lands after it.
pub type Ticket = u64;

struct Shared<R, T> {
    state: Mutex<Waiting<R>>,
    changed: Condvar,
    /// The ticket of the newest frame handed over; held while a frame is.
    landed: Mutex<Ticket>,
    sink: Box<dyn Fn(T) + Send + Sync>,
}

impl<R, T> Shared<R, T> {
    /// Hands `frame` over, unless a newer frame went first (a kept frame whose conversion was
    /// still running when the next one arrived and was handled at once).
    fn land(&self, ticket: Ticket, frame: T) {
        let mut newest = lock(&self.landed);
        if ticket >= *newest {
            *newest = ticket;
            (self.sink)(frame);
        }
    }
}

/// What a capture does with a frame (see [`Throttle::verdict`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Convert it and deliver it now with [`Throttle::deliver_now`].
    Now(Ticket),
    /// Too soon: [`keep`](Throttle::keep) its raw bytes; the throttle delivers it when due.
    Later(Ticket),
}

/// Holds back frames that come faster than the rate without losing the newest one.
pub struct Throttle<R: Send + 'static, T: Send + 'static = VideoFrame> {
    shared: Arc<Shared<R, T>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl<R: Send + 'static, T: Send + 'static> Throttle<R, T> {
    /// `convert` makes a frame kept earlier ready (on the throttle's thread) and `sink` takes
    /// every frame, kept or not, one at a time and in the order the frames arrived.
    pub fn new(
        fps: u32,
        convert: impl Fn(R) -> Option<T> + Send + 'static,
        sink: impl Fn(T) + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(Waiting {
                limiter: FrameLimiter::new(fps),
                kept: None,
                last_ticket: 0,
                stop: false,
            }),
            changed: Condvar::new(),
            landed: Mutex::new(0),
            sink: Box::new(sink),
        });
        let s = shared.clone();
        let thread = std::thread::spawn(move || {
            let mut st = lock(&s.state);
            loop {
                if st.stop {
                    return;
                }
                let now = Instant::now();
                if st.kept.is_none() {
                    st = s.changed.wait(st).unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                let due = st.limiter.due_at().unwrap_or(now);
                if now < due {
                    st = s
                        .changed
                        .wait_timeout(st, due - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    continue;
                }
                st.limiter.admit(now);
                let Some((ticket, raw)) = st.kept.take() else {
                    continue;
                };
                drop(st);
                if let Some(frame) = convert(raw) {
                    s.land(ticket, frame);
                }
                st = lock(&s.state);
            }
        });
        Self {
            shared,
            thread: Some(thread),
        }
    }

    /// A frame arrived at `now`: convert and deliver it at once, or keep it for later. Nothing
    /// is used up yet: a frame whose buffer turns out unusable leaves the kept frame and the
    /// time slot as they were.
    #[must_use]
    pub fn verdict(&self, now: Instant) -> Verdict {
        let mut st = lock(&self.shared.state);
        st.last_ticket += 1;
        let ticket = st.last_ticket;
        if st.limiter.admits(now) {
            Verdict::Now(ticket)
        } else {
            Verdict::Later(ticket)
        }
    }

    /// Delivers a frame the verdict said `Now` to, converted by the caller: it uses the time
    /// slot and drops an older kept frame.
    pub fn deliver_now(&self, ticket: Ticket, now: Instant, frame: T) {
        {
            let mut st = lock(&self.shared.state);
            st.limiter.admit(now);
            if st.kept.as_ref().is_some_and(|(t, _)| *t < ticket) {
                st.kept = None;
            }
        }
        self.shared.land(ticket, frame);
    }

    /// Keeps the raw bytes of a frame the verdict said `Later` to, replacing an older one.
    pub fn keep(&self, ticket: Ticket, raw: R) {
        let mut st = lock(&self.shared.state);
        if st.kept.as_ref().is_none_or(|(t, _)| *t < ticket) {
            st.kept = Some((ticket, raw));
            self.shared.changed.notify_one();
        }
    }
}

impl<R: Send + 'static, T: Send + 'static> Drop for Throttle<R, T> {
    fn drop(&mut self) {
        lock(&self.shared.state).stop = true;
        self.shared.changed.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(id: u32) -> VideoFrame {
        VideoFrame::filled(16 + 2 * id, 16, 100)
    }
    fn id(f: &VideoFrame) -> u32 {
        (f.width - 16) / 2
    }

    #[test]
    fn two_frames_ten_milliseconds_apart_then_nothing_both_go_out() {
        let cell = Arc::new(FrameCell::default());
        let c = cell.clone();
        let feeder = std::thread::spawn(move || {
            c.put(picture(1));
            std::thread::sleep(Duration::from_millis(10));
            c.put(picture(2));
        });
        let mut limiter = FrameLimiter::new(30);
        let start = Instant::now();
        let mut got = Vec::new();
        while start.elapsed() < Duration::from_millis(300) {
            if let Some(f) = cell.take(&mut limiter, Duration::from_millis(50)) {
                got.push((id(&f), start.elapsed()));
            }
        }
        feeder.join().unwrap();
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), [1, 2]);
        // The second waited for its turn: at most one frame interval after it came.
        assert!(got[1].1 <= Duration::from_millis(10 + 40), "{:?}", got[1].1);
    }

    #[test]
    fn a_burst_faster_than_the_encoder_sends_the_newest_at_the_asked_rate() {
        let cell = Arc::new(FrameCell::default());
        let c = cell.clone();
        // 300 frames in 600 ms: 500 fps for a source asked for 30.
        // On a busy machine it takes longer.
        let feeder = std::thread::spawn(move || {
            let start = Instant::now();
            for i in 1..=300 {
                c.put(picture(i));
                std::thread::sleep(Duration::from_millis(2));
            }
            start.elapsed()
        });
        let mut limiter = FrameLimiter::new(30);
        let start = Instant::now();
        let mut got = Vec::new();
        while (!feeder.is_finished() || got.last() != Some(&300))
            && start.elapsed() < Duration::from_secs(30)
        {
            if let Some(f) = cell.take(&mut limiter, Duration::from_millis(50)) {
                got.push(id(&f));
            }
        }
        let took = feeder.join().unwrap().as_secs_f64();
        assert_eq!(got.last(), Some(&300), "the newest went out last: {got:?}");
        #[allow(clippy::cast_precision_loss)]
        let frames = got.len() as f64;
        assert!(
            (6.0..=took * 30.0 + 4.0).contains(&frames),
            "{frames} frames in {took} s for 30 fps"
        );
        assert!(got.windows(2).all(|w| w[0] < w[1]), "in order");
    }

    #[test]
    fn taking_from_an_empty_cell_ends_with_the_timeout() {
        let cell = FrameCell::default();
        let mut limiter = FrameLimiter::new(30);
        let t = Instant::now();
        assert!(cell.take(&mut limiter, Duration::from_millis(50)).is_none());
        let waited = t.elapsed();
        assert!(waited >= Duration::from_millis(45) && waited < Duration::from_millis(200));
    }

    /// A throttle of plain numbers: the raw is the frame; `got` collects what the sink took.
    fn counting(fps: u32) -> (Throttle<u32, u32>, Arc<Mutex<Vec<u32>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        (
            Throttle::new(fps, Some, move |f: u32| g.lock().unwrap().push(f)),
            got,
        )
    }

    fn now_ticket(v: Verdict) -> Ticket {
        match v {
            Verdict::Now(t) => t,
            Verdict::Later(_) => panic!("a frame on time was held back"),
        }
    }

    #[test]
    fn a_throttle_delivers_the_newest_frame_that_came_too_soon() {
        let (throttle, got) = counting(30);
        let t0 = Instant::now();
        let first = now_ticket(throttle.verdict(t0));
        throttle.deliver_now(first, t0, 1);
        // Two frames 10 ms after the first, then nothing.
        let Verdict::Later(a) = throttle.verdict(t0 + Duration::from_millis(10)) else {
            panic!("not held back");
        };
        throttle.keep(a, 2);
        let Verdict::Later(b) = throttle.verdict(t0 + Duration::from_millis(12)) else {
            panic!("not held back");
        };
        throttle.keep(b, 3);
        let end = Instant::now() + Duration::from_secs(2);
        while got.lock().unwrap().len() < 2 {
            assert!(Instant::now() < end, "the kept frame was never delivered");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*got.lock().unwrap(), vec![1, 3], "the newest, once");
        // Stopping is prompt, also with nothing kept.
        let t = Instant::now();
        drop(throttle);
        assert!(t.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn a_frame_delivered_now_replaces_one_kept_before() {
        let (throttle, got) = counting(30);
        let t0 = Instant::now();
        let first = now_ticket(throttle.verdict(t0));
        throttle.deliver_now(first, t0, 1);
        let Verdict::Later(a) = throttle.verdict(t0 + Duration::from_millis(5)) else {
            panic!("not held back");
        };
        throttle.keep(a, 2);
        // The next one is on schedule (and newer): the kept one is stale.
        let n = now_ticket(throttle.verdict(t0 + Duration::from_millis(33)));
        throttle.deliver_now(n, t0 + Duration::from_millis(33), 3);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*got.lock().unwrap(), vec![1, 3]);
    }

    #[test]
    fn a_kept_frame_still_converting_never_lands_after_a_newer_one() {
        // M5 / CD8: the throttle's thread took frame 2 and is converting it (slowly) when frame
        // 3 comes on schedule and is delivered at once. Frame 2 must not land afterwards.
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let (started_tx, started) = std::sync::mpsc::channel();
        let throttle = Throttle::new(
            30,
            move |raw: u32| {
                started_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                Some(raw)
            },
            move |f: u32| g.lock().unwrap().push(f),
        );
        let t0 = Instant::now();
        let first = now_ticket(throttle.verdict(t0));
        throttle.deliver_now(first, t0, 1);
        let Verdict::Later(a) = throttle.verdict(t0 + Duration::from_millis(5)) else {
            panic!("not held back");
        };
        throttle.keep(a, 2);
        // Due after about 16 ms; the thread starts converting frame 2.
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let t3 = Instant::now() + Duration::from_millis(40);
        let n = now_ticket(throttle.verdict(t3));
        throttle.deliver_now(n, t3, 3);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(*got.lock().unwrap(), vec![1, 3], "frame 2 was stale");
    }

    #[test]
    fn a_frame_that_cannot_be_used_costs_neither_the_kept_frame_nor_the_slot() {
        // CD8: the verdict is only asked about; nothing is used up before the frame is ready.
        let (throttle, got) = counting(30);
        let t0 = Instant::now();
        let first = now_ticket(throttle.verdict(t0));
        throttle.deliver_now(first, t0, 1);
        let Verdict::Later(a) = throttle.verdict(t0 + Duration::from_millis(5)) else {
            panic!("not held back");
        };
        throttle.keep(a, 2);
        // A frame on schedule whose buffer is unusable: the capture does nothing with it.
        let at = t0 + Duration::from_millis(40);
        assert!(matches!(throttle.verdict(at), Verdict::Now(_)));
        // The kept frame still comes out, and the slot is still free for the next frame.
        let end = Instant::now() + Duration::from_secs(2);
        while got.lock().unwrap().len() < 2 {
            assert!(Instant::now() < end, "the kept frame was lost");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*got.lock().unwrap(), vec![1, 2]);
    }
}
