// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Pixel format conversion to I420 for the Windows capture backends (Media Foundation gives
//! NV12 or YUY2, Windows.Graphics.Capture gives BGRA). Pure functions on byte slices, so they
//! are tested on every platform. BT.601, studio range; odd sizes are cropped to even; `stride`
//! is the byte length of a row in the source (rows may be padded).

use crate::frame::VideoFrame;

/// A new frame of the even size at most `width` x `height`, or `None` when that is empty.
fn target(width: u32, height: u32) -> Option<VideoFrame> {
    let (w, h) = (width & !1, height & !1);
    (w > 0 && h > 0).then(|| VideoFrame::filled(w, h, 0))
}

/// BGRA or BGRx (4 bytes a pixel, blue first) to I420.
#[must_use]
#[allow(clippy::many_single_char_names)]
pub fn bgra_to_i420(data: &[u8], stride: usize, width: u32, height: u32) -> Option<VideoFrame> {
    let mut out = target(width, height)?;
    let (w, h) = (out.width as usize, out.height as usize);
    if stride < w * 4 || data.len() < stride * (h - 1) + w * 4 {
        return None;
    }
    let rgb = |r: usize, c: usize| {
        let p = &data[r * stride + c * 4..];
        (i32::from(p[2]), i32::from(p[1]), i32::from(p[0]))
    };
    for r in 0..h {
        for c in 0..w {
            let (cr, cg, cb) = rgb(r, c);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let y = (((66 * cr + 129 * cg + 25 * cb + 128) >> 8) + 16) as u8;
            out.y[r * w + c] = y;
        }
    }
    for r in (0..h).step_by(2) {
        for c in (0..w).step_by(2) {
            let mut sum = (0, 0, 0);
            for (dr, dc) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let (a, b, d) = rgb(r + dr, c + dc);
                sum = (sum.0 + a, sum.1 + b, sum.2 + d);
            }
            let (cr, cg, cb) = (sum.0 / 4, sum.1 / 4, sum.2 / 4);
            let i = r / 2 * (w / 2) + c / 2;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                out.u[i] = (((-38 * cr - 74 * cg + 112 * cb + 128) >> 8) + 128) as u8;
                out.v[i] = (((112 * cr - 94 * cg - 18 * cb + 128) >> 8) + 128) as u8;
            }
        }
    }
    Some(out)
}

/// NV12 (a Y plane of `stride * height` bytes, then interleaved U and V at half height) to I420.
#[must_use]
pub fn nv12_to_i420(data: &[u8], stride: usize, width: u32, height: u32) -> Option<VideoFrame> {
    let mut out = target(width, height)?;
    let (w, h) = (out.width as usize, out.height as usize);
    // The chroma plane starts after all `height` rows of the source, which may be odd.
    let rows = height as usize;
    if stride < w || data.len() < stride * rows + stride * (h / 2) {
        return None;
    }
    for r in 0..h {
        out.y[r * w..][..w].copy_from_slice(&data[r * stride..][..w]);
    }
    for r in 0..h / 2 {
        let row = &data[stride * rows + r * stride..];
        for c in 0..w / 2 {
            out.u[r * (w / 2) + c] = row[c * 2];
            out.v[r * (w / 2) + c] = row[c * 2 + 1];
        }
    }
    Some(out)
}

/// YUY2 (Y0 U Y1 V, 2 bytes a pixel) to I420: chroma of the even rows.
#[must_use]
pub fn yuy2_to_i420(data: &[u8], stride: usize, width: u32, height: u32) -> Option<VideoFrame> {
    let mut out = target(width, height)?;
    let (w, h) = (out.width as usize, out.height as usize);
    if stride < w * 2 || data.len() < stride * (h - 1) + w * 2 {
        return None;
    }
    for r in 0..h {
        let row = &data[r * stride..];
        for c in 0..w {
            out.y[r * w + c] = row[c * 2];
        }
        if r % 2 == 0 {
            for c in 0..w / 2 {
                out.u[r / 2 * (w / 2) + c] = row[c * 4 + 1];
                out.v[r / 2 * (w / 2) + c] = row[c * 4 + 3];
            }
        }
    }
    Some(out)
}

/// The index of the best capture mode of `modes` (`(width, height, fps)`): the largest picture
/// that fits `max_w` x `max_h`, and among those the first with at least 30 fps (else the
/// fastest). When none fits, the smallest picture with the same choice among its modes (the
/// engine scales it down). `None` only for an empty list.
#[must_use]
pub fn pick_mode(modes: &[(u32, u32, u32)], max_w: u32, max_h: u32) -> Option<usize> {
    let area = |m: &(u32, u32, u32)| u64::from(m.0) * u64::from(m.1);
    let fitting: Vec<usize> = (0..modes.len())
        .filter(|&i| modes[i].0 <= max_w && modes[i].1 <= max_h)
        .collect();
    let (pool, want) = if fitting.is_empty() {
        let smallest = modes.iter().map(area).min()?;
        let same = (0..modes.len())
            .filter(|&i| area(&modes[i]) == smallest)
            .collect();
        (same, smallest)
    } else {
        let biggest = fitting.iter().map(|&i| area(&modes[i])).max()?;
        (fitting, biggest)
    };
    let same: Vec<usize> = pool
        .into_iter()
        .filter(|&i| area(&modes[i]) == want)
        .collect();
    same.iter()
        .copied()
        .find(|&i| modes[i].2 >= 30)
        .or_else(|| same.iter().copied().max_by_key(|&i| modes[i].2))
}

/// A camera's raw pixel format as the Windows source reader delivers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// Planar Y, interleaved UV.
    Nv12,
    /// Packed Y0 U Y1 V.
    Yuy2,
}

/// What to ask the reader for, in order: NV12 (cheapest), then YUY2 (converted here) when the
/// reader cannot convert the native mode to NV12.
pub const FORMAT_PREFERENCE: [PixelFormat; 2] = [PixelFormat::Nv12, PixelFormat::Yuy2];

/// A tightly packed camera frame of `format` to I420.
#[must_use]
pub fn to_i420(format: PixelFormat, data: &[u8], width: u32, height: u32) -> Option<VideoFrame> {
    match format {
        PixelFormat::Nv12 => nv12_to_i420(data, width as usize, width, height),
        PixelFormat::Yuy2 => yuy2_to_i420(data, width as usize * 2, width, height),
    }
}

/// What to do with one `ReadSample` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadFlow {
    /// A picture: convert and deliver it.
    Frame,
    /// No picture this time (a gap, a tick): read again.
    Skip,
    /// The capture is over; the text says why.
    End(&'static str),
}

/// Judges the `MF_SOURCE_READER_FLAG` bits of a read (`ERROR` 0x1, `ENDOFSTREAM` 0x2).
#[must_use]
pub fn read_flow(flags: u32, has_sample: bool) -> ReadFlow {
    if flags & 0x1 != 0 {
        ReadFlow::End("The camera reported an error and stopped.")
    } else if flags & 0x2 != 0 {
        ReadFlow::End("The camera stopped delivering pictures.")
    } else if has_sample {
        ReadFlow::Frame
    } else {
        ReadFlow::Skip
    }
}
