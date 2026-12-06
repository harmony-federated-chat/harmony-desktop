// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The bundled colour emoji font.
//!
//! Emoji used to render as blank boxes. The text engine (cosmic-text) finds emoji through its
//! fallback list, which on Linux names "Noto Color Emoji" - and current Linux distributions ship
//! that font as `COLRv1`, a colour format the engine cannot draw (it handles `COLRv0` and bitmaps).
//! The glyphs are found but come out empty. So the app carries Twemoji, a `COLRv0` font, and the
//! view draws emoji in it explicitly (see [`crate::richtext`]), whatever the system has.

use iced::Font;

/// Twemoji 14.0.2 (CC-BY 4.0 graphics, MIT code); see `assets/fonts/README.md`.
pub const TWEMOJI_BYTES: &[u8] = include_bytes!("../assets/fonts/Twemoji.ttf");

/// The family name inside the font file.
pub const EMOJI: Font = Font::with_name("Twemoji");

/// `Inter` (UI and chat text), static instances: Regular, `SemiBold` and Bold. SIL OFL 1.1.
pub const INTER_REGULAR_BYTES: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
pub const INTER_SEMIBOLD_BYTES: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
pub const INTER_BOLD_BYTES: &[u8] = include_bytes!("../assets/fonts/Inter-Bold.ttf");
/// `Newsreader` (headings), static instances: Regular, Medium and Italic. SIL OFL 1.1.
pub const NEWSREADER_REGULAR_BYTES: &[u8] =
    include_bytes!("../assets/fonts/Newsreader-Regular.ttf");
pub const NEWSREADER_MEDIUM_BYTES: &[u8] = include_bytes!("../assets/fonts/Newsreader-Medium.ttf");
pub const NEWSREADER_ITALIC_BYTES: &[u8] = include_bytes!("../assets/fonts/Newsreader-Italic.ttf");

/// The default font of the app.
pub const SANS: Font = Font::with_name("Inter");
/// The heading font.
pub const SERIF: Font = Font {
    weight: iced::font::Weight::Medium,
    ..Font::with_name("Newsreader")
};
