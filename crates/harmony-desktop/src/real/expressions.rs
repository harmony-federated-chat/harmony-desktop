// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Custom emoji, stickers and pins on the real backend (chat spec §2.16, §2.17): the SDK's types
//! mapped to the UI's, and the reading of the picture a user chose.

use std::path::Path;

use harmony_client::chat::{self as sdk};

use super::{fail, mime_of};
use crate::backend::{BackendError, CustomEmoji, Expressions, Result, Sticker};

pub fn emoji(e: &sdk::CustomEmoji) -> CustomEmoji {
    CustomEmoji {
        id: e.id.clone(),
        name: e.name.clone(),
        animated: e.animated,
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

/// Reads the picture of an emoji or sticker: PNG, GIF or WebP up to `limit` bytes.
pub async fn read_picture(
    path: &Path,
    limit: usize,
    what: &str,
) -> Result<(Vec<u8>, &'static str)> {
    let name = path.display().to_string();
    let mime = mime_of(&name);
    if !matches!(mime, "image/png" | "image/gif" | "image/webp") {
        return fail("Choose a PNG, GIF or WebP image.");
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| BackendError(format!("{name}: {e}")))?;
    if bytes.len() > limit {
        return fail(format!(
            "The picture is larger than {} KB. Choose a smaller one for the {what}.",
            limit / 1024
        ));
    }
    Ok((bytes, mime))
}

/// Emoji pictures are at most this big (spec §7).
pub const EMOJI_LIMIT: usize = 256 * 1024;
/// Sticker pictures are at most this big.
pub const STICKER_LIMIT: usize = 512 * 1024;
