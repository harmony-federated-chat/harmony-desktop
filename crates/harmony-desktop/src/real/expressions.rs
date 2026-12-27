// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Custom emoji, stickers and pins on the real backend (chat spec §2.16, §2.17): the SDK's types
//! mapped to the UI's, and the reading of the picture a user chose.

use std::path::Path;

use harmony_client::chat::{self as sdk};

use super::{fail, mime_of};
use crate::backend::{
    BackendError, CommunityId, CustomEmoji, EmojiGroup, Expressions, Result, Sticker,
};

pub fn emoji(e: &sdk::CustomEmoji) -> CustomEmoji {
    CustomEmoji {
        id: e.id.clone(),
        name: e.name.clone(),
        animated: e.animated,
    }
}

pub fn group(g: &sdk::EmojiGroup) -> EmojiGroup {
    EmojiGroup {
        community: CommunityId::new(&g.community_id),
        name: g.community_name.clone(),
        own: g.own,
        sendable: g.sendable,
        emoji: g.emoji.iter().map(emoji).collect(),
    }
}

pub fn sticker(s: &sdk::Sticker) -> Sticker {
    Sticker {
        id: s.id.clone(),
        name: s.name.clone(),
        description: s.description.clone().unwrap_or_default(),
        animated: s.animated,
    }
}

pub fn expressions(emoji_list: &[sdk::CustomEmoji], stickers: &[sdk::Sticker]) -> Expressions {
    Expressions {
        emoji: emoji_list.iter().map(emoji).collect(),
        stickers: stickers.iter().map(sticker).collect(),
    }
}

/// Reads the picture of an emoji or sticker: PNG, JPEG, GIF or WebP. A still picture that is too
/// big is shrunk to fit `side` pixels (and sent as PNG); an animated one must already be at most
/// `limit` bytes.
pub async fn read_picture(
    path: &Path,
    limit: usize,
    side: u32,
    what: &str,
) -> Result<(Vec<u8>, &'static str)> {
    let name = path.display().to_string();
    let mime = mime_of(&name);
    if !matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        return fail("Choose a PNG, JPEG, GIF or WebP image.");
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| BackendError(format!("{name}: {e}")))?;
    let (bytes, mime) = tokio::task::spawn_blocking(move || fit(bytes, mime, side, limit))
        .await
        .map_err(|e| BackendError(e.to_string()))?
        .map_err(|e| BackendError(format!("{name} cannot be used: {e}")))?;
    if bytes.len() > limit {
        return fail(format!(
            "The picture is larger than {} KB. Choose a smaller one for the {what}.",
            limit / 1024
        ));
    }
    Ok((bytes, mime))
}

/// Emoji pictures are at most this big (spec §7).
pub const EMOJI_LIMIT: usize = 512 * 1024;
/// Sticker pictures are at most this big.
pub const STICKER_LIMIT: usize = 1024 * 1024;
/// The longest side of an emoji and of a sticker, in pixels (spec §7).
pub const EMOJI_SIDE: u32 = 256;
pub const STICKER_SIDE: u32 = 512;

/// A still picture that is over `limit` bytes or `side` pixels, shrunk to fit and made a PNG.
/// Animated pictures (GIF, animated WebP) and anything that can't be decoded stay as they are;
/// the caller's checks then say what is wrong.
fn fit(
    bytes: Vec<u8>,
    mime: &'static str,
    side: u32,
    limit: usize,
) -> std::result::Result<(Vec<u8>, &'static str), String> {
    use image::{GenericImageView, ImageFormat, imageops::FilterType};
    if mime == "image/gif" || (mime == "image/webp" && is_animated_webp(&bytes)) {
        return Ok((bytes, mime));
    }
    // The same check as for others' pictures: a small file can ask for gigabytes.
    if let Ok((w, h)) = crate::images::dimensions(&bytes)
        && u64::from(w) * u64::from(h) > crate::images::MAX_PIXELS
    {
        return Err(format!("it is too large to show ({w} x {h} pixels)"));
    }
    let Ok(img) = image::load_from_memory(&bytes) else {
        return Ok((bytes, mime));
    };
    let (w, h) = img.dimensions();
    if bytes.len() <= limit && w <= side && h <= side && mime != "image/jpeg" {
        return Ok((bytes, mime));
    }
    let small = if w > side || h > side {
        img.resize(side, side, FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = std::io::Cursor::new(Vec::new());
    if small.write_to(&mut out, ImageFormat::Png).is_err() {
        return Ok((bytes, mime));
    }
    Ok((out.into_inner(), "image/png"))
}

fn is_animated_webp(bytes: &[u8]) -> bool {
    image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes))
        .is_ok_and(|d| d.has_animation())
}

#[cfg(test)]
mod fit_tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 251) as u8, (y % 241) as u8, ((x * y) % 239) as u8, 255])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_picture_with_too_many_pixels_is_refused_before_it_is_decoded() {
        let bytes = crate::images::limit_tests::claims(12_000, 10_000);
        let e = fit(bytes, "image/png", EMOJI_SIDE, EMOJI_LIMIT).unwrap_err();
        assert!(e.contains("too large"), "{e}");
    }

    #[test]
    fn a_big_still_picture_is_shrunk_to_fit() {
        let (bytes, mime) = fit(png(1200, 600), "image/png", EMOJI_SIDE, EMOJI_LIMIT).unwrap();
        assert_eq!(mime, "image/png");
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (256, 128));
        assert!(bytes.len() <= EMOJI_LIMIT);
    }

    #[test]
    fn a_small_picture_is_left_alone() {
        let original = png(64, 64);
        let (bytes, _) = fit(original.clone(), "image/png", EMOJI_SIDE, EMOJI_LIMIT).unwrap();
        assert_eq!(bytes, original);
    }

    #[test]
    fn a_gif_is_never_changed() {
        let junk = vec![0_u8; 10];
        assert_eq!(fit(junk.clone(), "image/gif", 256, 1).unwrap().0, junk);
    }
}
