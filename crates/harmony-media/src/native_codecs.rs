// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! libopus (the `opus` crate) and libvpx (`shiguredo_libvpx`) behind [`crate::codec`]'s traits.

use crate::backend::MediaError;
use crate::codec::{AudioDecoder, AudioEncoder, Codecs, EncodedFrame, VideoDecoder, VideoEncoder};
use crate::frame::{SAMPLE_RATE, VideoFrame};

fn failed(e: impl std::fmt::Display) -> MediaError {
    MediaError::Failed(e.to_string())
}

/// libopus and libvpx.
pub struct NativeCodecs;

impl Codecs for NativeCodecs {
    fn opus_encoder(&self, bitrate: u32) -> Result<Box<dyn AudioEncoder>, MediaError> {
        let mut enc =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)
                .map_err(failed)?;
        // harmony-voice §4.4: CBR, in-band FEC.
        enc.set_bitrate(opus::Bitrate::Bits(
            i32::try_from(bitrate).unwrap_or(32_000),
        ))
        .map_err(failed)?;
        enc.set_vbr(false).map_err(failed)?;
        enc.set_inband_fec(true).map_err(failed)?;
        enc.set_packet_loss_perc(10).map_err(failed)?;
        Ok(Box::new(OpusEncoder(enc)))
    }

    fn opus_decoder(&self) -> Result<Box<dyn AudioDecoder>, MediaError> {
        let dec = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono).map_err(failed)?;
        Ok(Box::new(OpusDecoder(dec)))
    }

    fn vp8_encoder(
        &self,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    ) -> Result<Box<dyn VideoEncoder>, MediaError> {
        use shiguredo_libvpx as vpx;
        let mut config = vpx::EncoderConfig::new(
            width as usize,
            height as usize,
            vpx::ImageFormat::I420,
            vpx::CodecConfig::Vp8(vpx::Vp8Config::default()),
        );
        config.fps_numerator = fps.max(1) as usize;
        config.target_bitrate = bitrate as usize;
        config.deadline = vpx::EncodingDeadline::Realtime;
        config.rate_control = vpx::RateControlMode::Cbr;
        config.cpu_used = Some(10);
        config.min_quantizer = 2;
        config.max_quantizer = 56;
        config.error_resilient = true;
        config.lag_in_frames = None;
        // A keyframe every 10 s at most; receivers ask with PLI when they need one sooner.
        config.keyframe_interval = std::num::NonZeroUsize::new(fps.max(1) as usize * 10);
        let enc = vpx::Encoder::new(config).map_err(failed)?;
        Ok(Box::new(Vp8Encoder { enc, width, height }))
    }

    fn vp8_decoder(&self) -> Result<Box<dyn VideoDecoder>, MediaError> {
        use shiguredo_libvpx as vpx;
        let dec =
            vpx::Decoder::new(vpx::DecoderConfig::new(vpx::DecoderCodec::Vp8)).map_err(failed)?;
        Ok(Box::new(Vp8Decoder(dec)))
    }
}

struct OpusEncoder(opus::Encoder);

impl AudioEncoder for OpusEncoder {
    fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, MediaError> {
        self.0.encode_vec(pcm, 1500).map_err(failed)
    }

    fn set_bitrate(&mut self, bitrate: u32) -> Result<(), MediaError> {
        let bits = i32::try_from(bitrate).map_err(failed)?;
        self.0
            .set_bitrate(opus::Bitrate::Bits(bits))
            .map_err(failed)
    }
}

struct OpusDecoder(opus::Decoder);

impl AudioDecoder for OpusDecoder {
    fn decode(&mut self, packet: Option<&[u8]>, fec: bool) -> Result<Vec<i16>, MediaError> {
        // Up to 120 ms per packet; a concealed one is 20 ms (PLC fills the buffer it is given).
        let mut out = vec![0i16; if packet.is_some() && !fec { 5760 } else { 960 }];
        let n = self
            .0
            .decode(packet.unwrap_or(&[]), &mut out, fec)
            .map_err(failed)?;
        out.truncate(n);
        Ok(out)
    }
}

struct Vp8Encoder {
    enc: shiguredo_libvpx::Encoder,
    width: u32,
    height: u32,
}

impl VideoEncoder for Vp8Encoder {
    fn set_bitrate(&mut self, bitrate: u32) -> Result<(), MediaError> {
        let params = shiguredo_libvpx::ReconfigureParams {
            target_bitrate: Some(bitrate as usize),
            ..Default::default()
        };
        self.enc.reconfigure(&params).map_err(failed)
    }

    fn encode(
        &mut self,
        frame: &VideoFrame,
        keyframe: bool,
    ) -> Result<Vec<EncodedFrame>, MediaError> {
        use shiguredo_libvpx as vpx;
        if (frame.width, frame.height) != (self.width, self.height) {
            return Err(MediaError::Failed(format!(
                "frame {}x{} for an encoder of {}x{}",
                frame.width, frame.height, self.width, self.height
            )));
        }
        let image = vpx::ImageData::I420 {
            y: &frame.y,
            u: &frame.u,
            v: &frame.v,
        };
        self.enc
            .encode(
                &image,
                &vpx::EncodeOptions {
                    force_keyframe: keyframe,
                },
            )
            .map_err(failed)?;
        let mut out = Vec::new();
        while let Some(f) = self.enc.next_frame() {
            out.push(EncodedFrame {
                data: f.data().to_vec(),
                keyframe: f.is_keyframe(),
            });
        }
        Ok(out)
    }
}

struct Vp8Decoder(shiguredo_libvpx::Decoder);

impl VideoDecoder for Vp8Decoder {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<VideoFrame>, MediaError> {
        // The size comes from the keyframe header, before libvpx allocates anything for it. A
        // delta frame has no size (libvpx keeps the last keyframe's, which was checked then).
        if let Some((w, h)) = keyframe_size(data)
            && (!(MIN_SIDE..=MAX_SIDE).contains(&w) || !(MIN_SIDE..=MAX_SIDE).contains(&h))
        {
            return Err(MediaError::Failed(format!(
                "a {w}x{h} picture is outside what calls use ({MIN_SIDE} to {MAX_SIDE})"
            )));
        }
        self.0.decode(data).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(f) = self.0.next_frame().map_err(failed)? {
            let (w, h) = (f.width(), f.height());
            let copy = |plane: &[u8], stride: usize, pw: usize, ph: usize| {
                let mut v = Vec::with_capacity(pw * ph);
                for row in 0..ph {
                    v.extend_from_slice(&plane[row * stride..row * stride + pw]);
                }
                v
            };
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let mut frame = VideoFrame {
                width: u32::try_from(w).map_err(failed)?,
                height: u32::try_from(h).map_err(failed)?,
                y: copy(f.y_plane(), f.y_stride(), w, h),
                u: copy(f.u_plane(), f.u_stride(), cw, ch),
                v: copy(f.v_plane(), f.v_stride(), cw, ch),
            };
            if w % 2 == 1 || h % 2 == 1 {
                // Keep the even-size promise of VideoFrame: crop the last row/column.
                frame = crop_even(&frame, cw)
                    .ok_or_else(|| MediaError::Failed(format!("a {w}x{h} picture")))?;
            }
            out.push(frame);
        }
        Ok(out)
    }
}

/// The smallest and largest side of a picture calls use (the encoder makes 16 at least, a
/// layer is 1920x1080 at most; 4096 leaves room).
const MIN_SIDE: u32 = 16;
const MAX_SIDE: u32 = 4096;

/// The picture size a VP8 keyframe declares (RFC 6386 section 9.1: a 3-byte tag whose first bit
/// is 0 for a keyframe, the start code `9d 01 2a`, then 14 bits each for width and height). `None`
/// for a delta frame, which has no size, and for data too short to say.
fn keyframe_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.first()? & 1 != 0 {
        return None;
    }
    let h = data.get(..10)?;
    if h[3..6] != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let side = |lo: u8, hi: u8| u32::from(lo) | (u32::from(hi & 0x3f) << 8);
    Some((side(h[6], h[7]), side(h[8], h[9])))
}

/// The picture without its last odd row and column; `None` when nothing would be left.
#[allow(clippy::cast_possible_truncation)]
fn crop_even(f: &VideoFrame, cw: usize) -> Option<VideoFrame> {
    let (w, h) = (f.width as usize & !1, f.height as usize & !1);
    if w == 0 || h == 0 {
        return None;
    }
    let mut out = VideoFrame::filled(w as u32, h as u32, 0);
    for row in 0..h {
        out.y[row * w..row * w + w].copy_from_slice(&f.y[row * f.width as usize..][..w]);
    }
    for row in 0..h / 2 {
        out.u[row * w / 2..][..w / 2].copy_from_slice(&f.u[row * cw..][..w / 2]);
        out.v[row * w / 2..][..w / 2].copy_from_slice(&f.v[row * cw..][..w / 2]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::native;

    /// A keyframe header of the given size followed by nothing libvpx could decode.
    fn header(w: u32, h: u32) -> Vec<u8> {
        let mut d = vec![0x10, 0, 0, 0x9d, 0x01, 0x2a];
        d.extend_from_slice(&u16::try_from(w).unwrap().to_le_bytes());
        d.extend_from_slice(&u16::try_from(h).unwrap().to_le_bytes());
        d
    }

    #[test]
    fn a_keyframe_of_an_absurd_size_is_refused_before_libvpx_allocates_it() {
        let mut dec = native().unwrap().vp8_decoder().unwrap();
        for (w, h) in [
            (16383, 16383),
            (4097, 100),
            (100, 4097),
            (1, 2),
            (2, 2),
            (15, 100),
        ] {
            let e = dec.decode(&header(w, h)).unwrap_err().to_string();
            assert!(e.contains("outside what calls use"), "{w}x{h}: {e}");
        }
        // Inside the limits it goes on to libvpx (which refuses this empty frame itself).
        let e = dec.decode(&header(16, 16)).unwrap_err().to_string();
        assert!(!e.contains("outside what calls use"), "{e}");
    }

    #[test]
    fn a_delta_frame_has_no_size_to_refuse() {
        assert_eq!(
            keyframe_size(&[0x11, 0, 0, 0x9d, 0x01, 0x2a, 1, 0, 1, 0]),
            None
        );
        assert_eq!(keyframe_size(&[0x10, 0, 0]), None);
        assert_eq!(keyframe_size(&header(17, 31)), Some((17, 31)));
    }

    #[test]
    fn an_odd_sized_picture_is_cropped_to_even() {
        // The engine's encoder only makes even sizes, and the wrapper refuses odd planes: an
        // 18x18 keyframe gets 17x17 in its header (both are two macroblocks of 16).
        let codecs = native().unwrap();
        let mut enc = codecs.vp8_encoder(18, 18, 30, 100_000).unwrap();
        let mut data = enc
            .encode(&VideoFrame::test_pattern(18, 18, 0), true)
            .unwrap()
            .remove(0)
            .data;
        data[6..10].copy_from_slice(&[17, 0, 17, 0]);
        assert_eq!(keyframe_size(&data), Some((17, 17)));
        let frames = native()
            .unwrap()
            .vp8_decoder()
            .unwrap()
            .decode(&data)
            .unwrap();
        assert_eq!((frames[0].width, frames[0].height), (16, 16));
        assert_eq!(frames[0].y.len(), 16 * 16);
    }

    #[test]
    fn cropping_never_gives_an_empty_picture() {
        assert!(crop_even(&VideoFrame::filled(2, 2, 0), 1).is_some());
        let one = VideoFrame {
            width: 1,
            height: 2,
            y: vec![0; 2],
            u: vec![0; 1],
            v: vec![0; 1],
        };
        assert!(crop_even(&one, 1).is_none());
    }
}
