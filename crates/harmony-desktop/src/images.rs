// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Pictures (avatars and community icons) by id: fetched once, decoded, kept in memory. A
//! picture that is still loading or failed to load shows as letters, so the cache only ever
//! answers "have it" or "not yet".

use std::collections::HashMap;

use iced::widget::image::Handle;

/// Pictures are kept at most this many pixels on a side; they are drawn small.
const MAX_SIDE: u32 = 512;

/// A decoded picture, made off the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Pictures with more pixels than this are not decoded: a small file can ask for gigabytes.
pub const MAX_PIXELS: u64 = 40_000_000;

/// A photo the user asked to see may have this many.
pub const MAX_OPENED_PIXELS: u64 = 110_000_000;

/// Decodes PNG, JPEG, GIF, WebP or BMP bytes and shrinks them to at most 512 pixels.
pub fn decode(bytes: &[u8]) -> Result<Decoded, String> {
    decode_within(bytes, MAX_SIDE)
}

/// The same with `side` as the longest side.
pub fn decode_within(bytes: &[u8], side: u32) -> Result<Decoded, String> {
    decode_limited(bytes, side, MAX_PIXELS)
}

/// The size in pixels, read from the header only.
pub fn dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    use image::ImageDecoder;
    let decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_decoder()
        .map_err(|e| e.to_string())?;
    Ok(decoder.dimensions())
}

/// [`decode_within`] for pictures of at most `max` pixels.
pub fn decode_limited(bytes: &[u8], side: u32, max: u64) -> Result<Decoded, String> {
    use image::{DynamicImage, ImageDecoder};
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_decoder()
        .map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > max {
        return Err(format!("it is too large to show ({w} x {h} pixels)"));
    }
    // Photos say which way up they are; a broken note about it is no reason to fail.
    let turn = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    // Shrunk first: turning a large photo would copy it.
    let mut img = if img.width().max(img.height()) > side {
        img.thumbnail(side, side)
    } else {
        img
    };
    img.apply_orientation(turn);
    let rgba = img.to_rgba8();
    Ok(Decoded {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

enum Entry {
    Loading,
    Ready(Handle),
    Failed,
}

#[derive(Default)]
pub struct ImageCache {
    entries: HashMap<String, Entry>,
}

impl ImageCache {
    /// The picture, once it is loaded.
    pub fn get(&self, id: &str) -> Option<&Handle> {
        match self.entries.get(id) {
            Some(Entry::Ready(h)) => Some(h),
            _ => None,
        }
    }

    /// Whether the picture has to be fetched now. Only the first ask for an id says yes; a
    /// picture that is loading, loaded or failed is not asked for again.
    pub fn request(&mut self, id: &str) -> bool {
        if self.entries.contains_key(id) {
            return false;
        }
        self.entries.insert(id.to_owned(), Entry::Loading);
        true
    }

    /// The result of a fetch.
    pub fn loaded(&mut self, id: &str, result: Result<Decoded, String>) {
        let entry = match result {
            Ok(d) => Entry::Ready(Handle::from_rgba(d.width, d.height, d.rgba)),
            Err(_) => Entry::Failed,
        };
        self.entries.insert(id.to_owned(), entry);
    }

    /// Lets pictures that failed be fetched again (after a reconnect, say).
    pub fn retry_failed(&mut self) {
        self.entries.retain(|_, e| !matches!(e, Entry::Failed));
    }

    #[cfg(test)]
    fn failed(&self, id: &str) -> bool {
        matches!(self.entries.get(id), Some(Entry::Failed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]));
        let mut out = std::io::Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn ok() -> Result<Decoded, String> {
        decode(&png(4, 4))
    }

    #[test]
    fn a_small_file_with_huge_dimensions_is_refused() {
        // 42 megapixels of one colour: a few kilobytes as a file.
        let img = image::GrayImage::new(7000, 6000);
        let mut out = std::io::Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let bytes = out.into_inner();
        assert!(bytes.len() < 1024 * 1024);
        let e = decode(&bytes).unwrap_err();
        assert!(e.contains("too large") && e.contains("7000 x 6000"), "{e}");
    }

    #[test]
    fn a_picture_is_fetched_once_and_then_kept() {
        let mut c = ImageCache::default();
        assert!(c.get("a").is_none());
        assert!(c.request("a"), "first ask fetches");
        assert!(!c.request("a"), "in flight: not fetched twice");
        assert!(c.get("a").is_none(), "letters while loading");
        c.loaded("a", ok());
        assert!(c.get("a").is_some());
        assert!(!c.request("a"), "a hit is not fetched again");
    }

    #[test]
    fn a_failure_falls_back_to_letters_and_is_not_retried_in_a_loop() {
        let mut c = ImageCache::default();
        assert!(c.request("a"));
        c.loaded("a", Err("404".into()));
        assert!(c.get("a").is_none());
        assert!(c.failed("a"));
        assert!(!c.request("a"));
        c.retry_failed();
        assert!(c.request("a"), "after a reconnect it may try again");
    }

    #[test]
    fn a_new_id_is_fetched_again() {
        let mut c = ImageCache::default();
        assert!(c.request("old"));
        c.loaded("old", ok());
        assert!(
            c.request("new"),
            "the icon changed: the new picture is fetched"
        );
        c.loaded("new", ok());
        assert!(c.get("new").is_some());
    }

    #[test]
    fn decoding_checks_and_shrinks() {
        assert!(decode(b"not an image").is_err());
        let d = decode(&png(1024, 512)).unwrap();
        assert_eq!((d.width, d.height), (512, 256));
        assert_eq!(d.rgba.len(), 512 * 256 * 4);
        let d = decode(&png(20, 10)).unwrap();
        assert_eq!((d.width, d.height), (20, 10));
    }
}

#[cfg(test)]
pub(crate) mod limit_tests {
    use super::*;

    pub(crate) fn encoded(w: u32, h: u32, format: image::ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(vec![]);
        let mut img = image::DynamicImage::ImageLuma8(image::GrayImage::new(w, h));
        // The GIF encoder takes no grey.
        if format == image::ImageFormat::Gif {
            img = img.to_rgba8().into();
        }
        img.write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    /// A BMP whose header claims `w` x `h` pixels.
    pub(crate) fn claims(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = encoded(4, 4, image::ImageFormat::Bmp);
        bytes[18..22].copy_from_slice(&w.to_le_bytes());
        bytes[22..26].copy_from_slice(&h.to_le_bytes());
        bytes
    }

    #[test]
    fn too_many_pixels_are_refused_in_every_format() {
        use image::ImageFormat as F;
        for format in [F::Png, F::Jpeg, F::Gif, F::WebP, F::Bmp] {
            let bytes = encoded(200, 100, format);
            assert_eq!(dimensions(&bytes).unwrap(), (200, 100), "{format:?}");
            let e = decode_limited(&bytes, 64, 10_000).unwrap_err();
            assert!(e.contains("too large"), "{format:?}: {e}");
            assert_eq!(decode_limited(&bytes, 64, 20_000).unwrap().width, 64);
        }
    }

    #[test]
    fn a_turned_photo_is_shown_upright() {
        // A JPEG with an EXIF part that says "turn a quarter right".
        let mut jpeg = encoded(40, 20, image::ImageFormat::Jpeg);
        let exif = b"\xff\xe1\x00\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        jpeg.splice(2..2, exif.iter().copied());
        let d = decode(&jpeg).unwrap();
        assert_eq!((d.width, d.height), (20, 40));
    }
}
