// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Pictures (avatars and community icons) by id: fetched once, decoded, kept in memory. A
//! picture that is still loading or failed to load shows as letters, so the cache only ever
//! answers "have it" or "not yet".

use std::collections::{HashMap, HashSet};

use iced::widget::image::Handle;
use image::imageops::FilterType;
use image::{Rgba, Rgba32FImage};

/// Attachment previews made with [`decode`] have at most this many pixels on a side.
const MAX_SIDE: u32 = 512;

/// The longest side of an avatar, icon or banner: what the server stores.
const STORED_SIDE: u32 = 1024;

/// The most pixels the shorter side of a kept version has. Nothing square is drawn larger, and a
/// wide banner (shorter side under this) is kept whole.
const TOP_SHORT: u32 = 512;

/// The shorter sides of the smaller versions. The graphics card's filter has no mipmaps and skips
/// pixels when it shrinks a lot, so there is a version near every size pictures are drawn at.
const LADDER: [u32; 18] = [
    256, 192, 128, 96, 80, 72, 64, 56, 48, 44, 40, 36, 32, 28, 24, 22, 20, 17,
];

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

/// Decodes an avatar, icon or banner into the versions it is drawn from, largest first. Slow
/// enough to be kept off the UI thread.
pub fn decode_picture(bytes: &[u8]) -> Result<Vec<Decoded>, String> {
    Ok(versions(decode_within(bytes, STORED_SIDE)?))
}

/// `full` (or its shrunk copy, see [`TOP_SHORT`]) and the smaller versions from [`LADDER`].
/// Nothing is scaled up.
fn versions(full: Decoded) -> Vec<Decoded> {
    let short = full.width.min(full.height);
    let mut source = premultiplied(&full);
    let top = if short > TOP_SHORT {
        source = shrunk(&source, TOP_SHORT);
        straight(&source)
    } else {
        let mut full = full;
        bleed(&mut full);
        full
    };
    let short = top.width.min(top.height);
    let mut out = vec![top];
    for side in LADDER.into_iter().filter(|s| *s < short) {
        out.push(straight(&shrunk(&source, side)));
    }
    out
}

/// Colours weighted by alpha, so that filtering does not mix in the colour of what is not seen.
fn premultiplied(d: &Decoded) -> Rgba32FImage {
    Rgba32FImage::from_fn(d.width, d.height, |x, y| {
        let i = (y as usize * d.width as usize + x as usize) * 4;
        let [r, g, b, a] = [0, 1, 2, 3].map(|c| f32::from(d.rgba[i + c]) / 255.0);
        Rgba([r * a, g * a, b * a, a])
    })
}

/// `source` with `short` pixels on its shorter side.
fn shrunk(source: &Rgba32FImage, short: u32) -> Rgba32FImage {
    let (w, h) = source.dimensions();
    let scale = f64::from(short) / f64::from(w.min(h));
    let side = |n: u32| (f64::from(n) * scale).round().max(1.0) as u32;
    image::imageops::resize(source, side(w), side(h), FilterType::Lanczos3)
}

/// Back to the plain colours the widget wants.
fn straight(img: &Rgba32FImage) -> Decoded {
    let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    let mut rgba = Vec::with_capacity(img.as_raw().len());
    for p in img.pixels() {
        let [r, g, b, a] = p.0;
        if byte(a) == 0 {
            rgba.extend([0; 4]);
        } else {
            rgba.extend([byte(r / a), byte(g / a), byte(b / a), byte(a)]);
        }
    }
    let mut d = Decoded {
        width: img.width(),
        height: img.height(),
        rgba,
    };
    bleed(&mut d);
    d
}

/// Gives clear pixels the colour of what is next to them: the graphics card blends neighbours
/// without regard to alpha, which would otherwise leave a dark or light rim.
fn bleed(d: &mut Decoded) {
    let (w, h) = (d.width as usize, d.height as usize);
    let mut changes = vec![];
    for y in 0..h {
        for x in 0..w {
            if d.rgba[(y * w + x) * 4 + 3] != 0 {
                continue;
            }
            let (mut sum, mut weight) = ([0u32; 3], 0u32);
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let p = &d.rgba[(ny * w + nx) * 4..][..4];
                    let a = u32::from(p[3]);
                    for c in 0..3 {
                        sum[c] += u32::from(p[c]) * a;
                    }
                    weight += a;
                }
            }
            if weight > 0 {
                changes.push(((y * w + x) * 4, sum.map(|s| (s / weight) as u8)));
            }
        }
    }
    for (i, colour) in changes {
        d.rgba[i..i + 3].copy_from_slice(&colour);
    }
}

/// One size of a loaded picture.
struct Version {
    width: u32,
    height: u32,
    handle: Handle,
}

enum Entry {
    Loading,
    /// Largest first, never empty.
    Ready(Vec<Version>),
    Failed,
}

pub struct ImageCache {
    entries: HashMap<String, Entry>,
    /// The entries that are emoji or stickers, and when each was last wanted: these are many,
    /// and only so many are kept.
    emoji: HashMap<String, u64>,
    clock: u64,
    /// The files already tried for a picture that several files may hold.
    tried: HashMap<String, HashSet<u64>>,
    /// The window's physical pixels per logical one.
    scale: f32,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            emoji: HashMap::new(),
            clock: 0,
            tried: HashMap::new(),
            scale: 1.0,
        }
    }
}

impl ImageCache {
    /// The window's scale factor, as it is now.
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
    }

    /// The picture for a place of `width` x `height` logical pixels, once it is loaded.
    pub fn at(&self, id: &str, width: f32, height: f32) -> Option<&Handle> {
        // Rounded up, but not for the noise of a float.
        let physical = |v: f32| (v * self.scale - 0.01).ceil().max(1.0) as u32;
        self.get(id, physical(width), physical(height))
    }

    /// The smallest version that covers `width` x `height` physical pixels, else the largest.
    pub fn get(&self, id: &str, width: u32, height: u32) -> Option<&Handle> {
        match self.entries.get(id) {
            Some(Entry::Ready(all)) => all
                .iter()
                .rev()
                .find(|v| v.width >= width && v.height >= height)
                .or_else(|| all.first())
                .map(|v| &v.handle),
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

    /// [`ImageCache::request`] for a picture that several files may hold: also yes when it
    /// failed and `attempt` was not tried.
    pub fn request_from(&mut self, id: &str, attempt: u64) -> bool {
        let untried = !self.tried.get(id).is_some_and(|t| t.contains(&attempt));
        let ask = match self.entries.get(id) {
            None => true,
            Some(Entry::Failed) => untried,
            Some(_) => false,
        };
        if ask {
            self.tried.entry(id.to_owned()).or_default().insert(attempt);
            self.entries.insert(id.to_owned(), Entry::Loading);
        }
        ask
    }

    /// Says which emoji and stickers are wanted now.
    pub fn want_emoji<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        self.clock += 1;
        for id in ids {
            self.emoji.insert(id.to_owned(), self.clock);
        }
    }

    /// How many emoji and stickers are on the way.
    pub fn emoji_loading(&self) -> usize {
        (self.emoji.keys())
            .filter(|id| matches!(self.entries.get(*id), Some(Entry::Loading)))
            .count()
    }

    /// Keeps at most `cap` emoji and stickers, dropping those wanted longest ago; what is wanted
    /// now or on the way stays.
    pub fn evict_emoji(&mut self, cap: usize) {
        let mut over = self.emoji.len().saturating_sub(cap);
        if over == 0 {
            return;
        }
        let mut old: Vec<(u64, String)> = (self.emoji.iter())
            .filter(|(id, at)| {
                **at < self.clock && !matches!(self.entries.get(*id), Some(Entry::Loading))
            })
            .map(|(id, at)| (*at, id.clone()))
            .collect();
        old.sort_unstable();
        for (_, id) in old {
            if over == 0 {
                break;
            }
            self.emoji.remove(&id);
            self.entries.remove(&id);
            self.tried.remove(&id);
            over -= 1;
        }
    }

    /// The result of a fetch.
    pub fn loaded(&mut self, id: &str, result: Result<Vec<Decoded>, String>) {
        let entry = match result {
            Ok(all) => Entry::Ready(
                all.into_iter()
                    .map(|d| Version {
                        width: d.width,
                        height: d.height,
                        handle: Handle::from_rgba(d.width, d.height, d.rgba),
                    })
                    .collect(),
            ),
            Err(_) => Entry::Failed,
        };
        self.entries.insert(id.to_owned(), entry);
    }

    /// Lets pictures that failed be fetched again (after a reconnect, say).
    pub fn retry_failed(&mut self) {
        self.entries.retain(|_, e| !matches!(e, Entry::Failed));
        self.tried.retain(|id, _| self.entries.contains_key(id));
    }

    /// Whether the picture was asked for and there is none.
    pub fn failed(&self, id: &str) -> bool {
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

    fn ok() -> Result<Vec<Decoded>, String> {
        decode_picture(&png(4, 4))
    }

    fn file(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(pixel(x, y)));
        let mut out = std::io::Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn cache(w: u32, h: u32) -> ImageCache {
        let mut c = ImageCache::default();
        c.loaded("p", decode_picture(&png(w, h)));
        c
    }

    fn size(h: Option<&Handle>) -> (u32, u32) {
        match h.expect("loaded") {
            Handle::Rgba { width, height, .. } => (*width, *height),
            h => panic!("{h:?}"),
        }
    }

    #[test]
    fn the_version_drawn_is_the_smallest_that_is_big_enough() {
        let c = cache(1024, 1024);
        for (drawn, kept) in [(17, 17), (40, 40), (41, 44), (130, 192), (280, 512)] {
            assert_eq!(size(c.get("p", drawn, drawn)), (kept, kept), "{drawn}");
        }
        assert_eq!(size(c.get("p", 2000, 2000)), (512, 512), "the largest kept");
    }

    #[test]
    fn the_size_follows_the_window_scale() {
        let mut c = cache(1024, 1024);
        assert_eq!(size(c.at("p", 40.0, 40.0)), (40, 40));
        c.set_scale(2.0);
        assert_eq!(size(c.at("p", 40.0, 40.0)), (80, 80));
        c.set_scale(1.25);
        assert_eq!(size(c.at("p", 40.0, 40.0)), (56, 56), "50 is needed");
    }

    #[test]
    fn a_wide_banner_covers_its_place() {
        let c = cache(1024, 400);
        assert_eq!(size(c.get("p", 244, 96)), (246, 96));
        assert_eq!(size(c.get("p", 340, 110)), (492, 192));
        assert_eq!(size(c.get("p", 900, 110)), (1024, 400), "kept whole");
    }

    #[test]
    fn a_small_picture_is_never_scaled_up() {
        let c = cache(30, 30);
        assert_eq!(size(c.get("p", 80, 80)), (30, 30));
        let all = decode_picture(&png(30, 30)).unwrap();
        assert!(all.iter().all(|d| d.width <= 30 && d.height <= 30));
        assert_eq!(all[1].width, 28);
    }

    #[test]
    fn fine_patterns_come_out_even_grey() {
        let checker = |x: u32, y: u32| (x + y).is_multiple_of(2);
        let lines = |x: u32, _: u32| x % 4 < 2;
        for (name, pattern) in [
            ("checker", &checker as &dyn Fn(u32, u32) -> bool),
            ("lines", &lines),
        ] {
            let bytes = file(1024, 1024, |x, y| {
                let v = if pattern(x, y) { 255 } else { 0 };
                [v, v, v, 255]
            });
            let all = decode_picture(&bytes).unwrap();
            let d = all.iter().find(|d| d.width == 40).unwrap();
            // Away from the edges, where the filter has less to look at.
            for y in 2..38 {
                for x in 2..38 {
                    let v = d.rgba[(y * 40 + x) * 4];
                    assert!((118..=138).contains(&v), "{name} at {x},{y}: {v}");
                }
            }
        }
    }

    #[test]
    fn transparent_edges_get_no_dark_rim() {
        // A white disc on clear black, as many icons are saved.
        let bytes = file(600, 600, |x, y| {
            let (dx, dy) = (x as f32 - 300.0, y as f32 - 300.0);
            if dx.hypot(dy) < 250.0 {
                [255; 4]
            } else {
                [0; 4]
            }
        });
        for d in decode_picture(&bytes).unwrap() {
            let w = d.width as usize;
            for (i, p) in d.rgba.chunks(4).enumerate() {
                let (x, y) = (i % w, i / w);
                if p[3] > 0 {
                    assert!(p[0] >= 250, "{w} at {x},{y}: {p:?}");
                    // The clear pixel beside a seen one is white too: it is blended with it.
                    for n in [i.wrapping_sub(1), i + 1, i.wrapping_sub(w), i + w] {
                        if let Some(beside) = d.rgba.get(n.saturating_mul(4)) {
                            assert!(*beside >= 250, "{w} beside {x},{y}");
                        }
                    }
                }
            }
        }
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
        assert!(c.get("a", 40, 40).is_none());
        assert!(c.request("a"), "first ask fetches");
        assert!(!c.request("a"), "in flight: not fetched twice");
        assert!(c.get("a", 40, 40).is_none(), "letters while loading");
        c.loaded("a", ok());
        assert!(c.get("a", 40, 40).is_some());
        assert!(!c.request("a"), "a hit is not fetched again");
    }

    #[test]
    fn a_failure_falls_back_to_letters_and_is_not_retried_in_a_loop() {
        let mut c = ImageCache::default();
        assert!(c.request("a"));
        c.loaded("a", Err("404".into()));
        assert!(c.get("a", 40, 40).is_none());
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
        assert!(c.get("new", 40, 40).is_some());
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

    #[test]
    fn emoji_drawn_longest_ago_are_dropped_beyond_the_cap() {
        let mut c = ImageCache::default();
        for id in ["a", "b", "c"] {
            c.want_emoji([id]);
            assert!(c.request(id));
            c.loaded(id, ok());
        }
        assert!(c.request("avatar"));
        c.loaded("avatar", ok());
        c.want_emoji(["a"]);
        c.evict_emoji(2);
        assert!(c.request("b"), "the oldest went and is fetched again");
        assert!(!c.request("a") && !c.request("c") && !c.request("avatar"));
        // What is wanted now stays, however many there are.
        c.want_emoji(["a", "c"]);
        c.evict_emoji(0);
        assert!(!c.request("a") && !c.request("c"));
    }

    #[test]
    fn a_failed_file_does_not_block_another() {
        let mut c = ImageCache::default();
        assert!(c.request_from("k", 1));
        assert!(!c.request_from("k", 2), "one is on the way");
        c.loaded("k", Err("broken".into()));
        assert!(!c.request_from("k", 1));
        assert!(c.request_from("k", 2));
        c.loaded("k", Err("broken".into()));
        assert!(!c.request_from("k", 1) && !c.request_from("k", 2));
        c.retry_failed();
        assert!(c.request_from("k", 1));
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
        img.write_to(&mut out, format).unwrap();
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
