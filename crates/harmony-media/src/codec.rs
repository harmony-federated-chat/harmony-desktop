// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Opus and VP8 behind small traits, so each platform can bring its own build of the libraries
//! (or hardware encoders later). [`native`] gives this platform's; on Linux they are libopus and
//! libvpx, built from source.

use crate::backend::MediaError;
use crate::frame::VideoFrame;

/// Encodes 20 ms of 48 kHz mono (960 samples) into one Opus packet (CBR, in-band FEC on).
pub trait AudioEncoder: Send {
    /// One packet.
    ///
    /// # Errors
    ///
    /// The codec failed.
    fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, MediaError>;

    /// Changes the bit rate (bit/s) for the next frames (bandwidth adaptation).
    ///
    /// # Errors
    ///
    /// The codec refused the rate.
    fn set_bitrate(&mut self, bitrate: u32) -> Result<(), MediaError>;
}

/// Decodes Opus packets to 48 kHz mono.
pub trait AudioDecoder: Send {
    /// The samples of `packet`; `None` conceals a lost packet (PLC). With `fec`, `packet` is the
    /// one after the lost one and its in-band FEC data rebuilds the lost one.
    ///
    /// # Errors
    ///
    /// The packet is corrupt.
    fn decode(&mut self, packet: Option<&[u8]>, fec: bool) -> Result<Vec<i16>, MediaError>;
}

/// One encoded video frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// The VP8 frame.
    pub data: Vec<u8>,
    /// A keyframe.
    pub keyframe: bool,
}

/// Encodes frames of one size into VP8 (real-time, error resilient).
pub trait VideoEncoder: Send {
    /// The frames the encoder gives back for `frame` (usually one; none when it drops one to
    /// keep the bit rate). `keyframe` forces a keyframe.
    ///
    /// # Errors
    ///
    /// The codec failed, or the frame has another size than the encoder.
    fn encode(
        &mut self,
        frame: &VideoFrame,
        keyframe: bool,
    ) -> Result<Vec<EncodedFrame>, MediaError>;

    /// Changes the target bit rate (bit/s) for the next frames (bandwidth adaptation).
    ///
    /// # Errors
    ///
    /// The codec refused the rate.
    fn set_bitrate(&mut self, bitrate: u32) -> Result<(), MediaError>;
}

/// Decodes VP8 frames.
pub trait VideoDecoder: Send {
    /// The pictures `data` decodes to (usually one).
    ///
    /// # Errors
    ///
    /// The frame is corrupt, or refers to a frame the decoder lacks (ask for a keyframe).
    fn decode(&mut self, data: &[u8]) -> Result<Vec<VideoFrame>, MediaError>;
}

/// Makes encoders and decoders.
pub trait Codecs: Send + Sync {
    /// An Opus encoder at `bitrate` bit/s.
    ///
    /// # Errors
    ///
    /// The library is missing or refused the settings.
    fn opus_encoder(&self, bitrate: u32) -> Result<Box<dyn AudioEncoder>, MediaError>;
    /// An Opus decoder.
    ///
    /// # Errors
    ///
    /// The library is missing.
    fn opus_decoder(&self) -> Result<Box<dyn AudioDecoder>, MediaError>;
    /// A VP8 encoder for `width` x `height` at `fps` and `bitrate` bit/s.
    ///
    /// # Errors
    ///
    /// The library is missing or refused the settings.
    fn vp8_encoder(
        &self,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    ) -> Result<Box<dyn VideoEncoder>, MediaError>;
    /// A VP8 decoder.
    ///
    /// # Errors
    ///
    /// The library is missing.
    fn vp8_decoder(&self) -> Result<Box<dyn VideoDecoder>, MediaError>;
}

/// This platform's codecs (Linux: libopus and libvpx).
///
/// # Errors
///
/// [`MediaError::Unsupported`] where the engine has no native codecs yet (Windows: libopus and libvpx too).
pub fn native() -> Result<std::sync::Arc<dyn Codecs>, MediaError> {
    #[cfg(any(target_os = "linux", windows))]
    {
        Ok(std::sync::Arc::new(crate::native_codecs::NativeCodecs))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Err(MediaError::Unsupported("native codecs".into()))
    }
}
