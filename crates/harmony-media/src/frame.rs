// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Raw media: 10 ms of 48 kHz mono audio, and I420 video frames.

/// The engine's audio rate (Opus, harmony-voice §4.4).
pub const SAMPLE_RATE: u32 = 48_000;
/// Samples in one 10 ms frame, the unit of capture, processing and playout.
pub const FRAME_SAMPLES: usize = 480;

/// 10 ms of mono audio at 48 kHz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFrame {
    /// [`FRAME_SAMPLES`] samples.
    pub samples: Vec<i16>,
}

impl AudioFrame {
    /// 10 ms of silence.
    #[must_use]
    pub fn silence() -> Self {
        Self {
            samples: vec![0; FRAME_SAMPLES],
        }
    }

    /// 10 ms of a sine at `freq` Hz, continuing from `phase` (in turns), at about a third of
    /// full scale.
    #[must_use]
    pub fn tone(freq: f64, phase: &mut f64) -> Self {
        let step = freq / f64::from(SAMPLE_RATE);
        let samples = (0..FRAME_SAMPLES)
            .map(|_| {
                let s = (*phase * std::f64::consts::TAU).sin() * 10_000.0;
                *phase = (*phase + step).fract();
                #[allow(clippy::cast_possible_truncation)]
                let s = s as i16;
                s
            })
            .collect();
        Self { samples }
    }
}

/// The frequency of a tone in `samples` (48 kHz), from its zero crossings; 0 for silence.
#[must_use]
pub fn tone_frequency(samples: &[i16]) -> f64 {
    let loud = samples.iter().any(|s| s.unsigned_abs() > 500);
    if !loud || samples.len() < 2 {
        return 0.0;
    }
    let crossings = samples
        .windows(2)
        .filter(|w| (w[0] < 0) != (w[1] < 0))
        .count();
    #[allow(clippy::cast_precision_loss)]
    let secs = samples.len() as f64 / f64::from(SAMPLE_RATE);
    #[allow(clippy::cast_precision_loss)]
    let f = crossings as f64 / 2.0 / secs;
    f
}

/// A video frame in I420 (Y plane, then U and V at half resolution), planes tightly packed.
/// Width and height are even.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height` luma bytes.
    pub y: Vec<u8>,
    /// `width/2 * height/2` bytes.
    pub u: Vec<u8>,
    /// `width/2 * height/2` bytes.
    pub v: Vec<u8>,
}

impl VideoFrame {
    /// A grey frame (luma `level`) of `width` x `height`, rounded down to even sizes.
    #[must_use]
    pub fn filled(width: u32, height: u32, level: u8) -> Self {
        let (w, h) = (width & !1, height & !1);
        let (cw, ch) = (w / 2, h / 2);
        Self {
            width: w,
            height: h,
            y: vec![level; (w * h) as usize],
            u: vec![128; (cw * ch) as usize],
            v: vec![128; (cw * ch) as usize],
        }
    }

    /// The test pattern of the fake camera and screen: eight vertical bars from dark to bright
    /// (luma 16 + 29 * bar), with a white 1/8-wide block moving along the bottom row with `n`.
    #[must_use]
    pub fn test_pattern(width: u32, height: u32, n: u64) -> Self {
        let mut f = Self::filled(width, height, 0);
        let (w, h) = (f.width as usize, f.height as usize);
        let block = (w / 8).max(2);
        #[allow(clippy::cast_possible_truncation)]
        let at = (n as usize * 4) % w.max(1);
        for row in 0..h {
            for col in 0..w {
                #[allow(clippy::cast_possible_truncation)]
                let bar = (col * 8 / w) as u8;
                let moving = row >= h - h / 8 && col >= at && col < at + block;
                f.y[row * w + col] = if moving { 235 } else { 16 + 29 * bar };
            }
        }
        f
    }

    /// The mean luma of the rectangle `x0..x1`, `y0..y1`.
    #[must_use]
    pub fn mean_luma(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> f64 {
        let w = self.width as usize;
        let mut sum = 0u64;
        let mut n = 0u64;
        for row in y0 as usize..y1 as usize {
            for col in x0 as usize..x1 as usize {
                sum += u64::from(self.y[row * w + col]);
                n += 1;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let m = sum as f64 / n.max(1) as f64;
        m
    }

    /// The frame shrunk by `factor` (1, 2 or 4: simulcast layers `f`, `h`, `q`), by averaging
    /// blocks; sizes are rounded down to even.
    #[must_use]
    pub fn downscale(&self, factor: u32) -> Self {
        if factor <= 1 {
            return self.clone();
        }
        let mut out = Self::filled(self.width / factor, self.height / factor, 0);
        let plane = |src: &[u8], sw: u32, dst: &mut [u8], dw: u32, dh: u32| {
            for row in 0..dh {
                for col in 0..dw {
                    let mut sum = 0u32;
                    for dy in 0..factor {
                        for dx in 0..factor {
                            let i = (row * factor + dy) * sw + col * factor + dx;
                            sum += u32::from(src[i as usize]);
                        }
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let v = (sum / (factor * factor)) as u8;
                    dst[(row * dw + col) as usize] = v;
                }
            }
        };
        let (w, h) = (out.width, out.height);
        plane(&self.y, self.width, &mut out.y, w, h);
        plane(&self.u, self.width / 2, &mut out.u, w / 2, h / 2);
        plane(&self.v, self.width / 2, &mut out.v, w / 2, h / 2);
        out
    }

    /// The frame resized to `width` x `height` (rounded down to even), nearest neighbour.
    #[must_use]
    pub fn resize(&self, width: u32, height: u32) -> Self {
        let mut out = Self::filled(width.max(2), height.max(2), 0);
        #[allow(clippy::cast_possible_truncation)]
        let plane = |src: &[u8], sw: u32, sh: u32, dst: &mut [u8], dw: u32, dh: u32| {
            for row in 0..dh {
                let sr = (u64::from(row) * u64::from(sh) / u64::from(dh)) as u32;
                for col in 0..dw {
                    let sc = (u64::from(col) * u64::from(sw) / u64::from(dw)) as u32;
                    dst[(row * dw + col) as usize] = src[(sr * sw + sc) as usize];
                }
            }
        };
        let (w, h) = (out.width, out.height);
        plane(&self.y, self.width, self.height, &mut out.y, w, h);
        plane(
            &self.u,
            self.width / 2,
            self.height / 2,
            &mut out.u,
            w / 2,
            h / 2,
        );
        plane(
            &self.v,
            self.width / 2,
            self.height / 2,
            &mut out.v,
            w / 2,
            h / 2,
        );
        out
    }
}
