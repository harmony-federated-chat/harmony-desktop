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
                frame = crop_even(&frame, cw, ch);
            }
            out.push(frame);
        }
        Ok(out)
    }
}

#[allow(clippy::cast_possible_truncation)]
fn crop_even(f: &VideoFrame, cw: usize, _ch: usize) -> VideoFrame {
    let (w, h) = (f.width as usize & !1, f.height as usize & !1);
    let mut out = VideoFrame::filled(w as u32, h as u32, 0);
    for row in 0..h {
        out.y[row * w..row * w + w].copy_from_slice(&f.y[row * f.width as usize..][..w]);
    }
    for row in 0..h / 2 {
        out.u[row * w / 2..][..w / 2].copy_from_slice(&f.u[row * cw..][..w / 2]);
        out.v[row * w / 2..][..w / 2].copy_from_slice(&f.v[row * cw..][..w / 2]);
    }
    out
}
