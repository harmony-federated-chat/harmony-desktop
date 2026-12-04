// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! QR codes as images, for the new-device link.

use iced::widget::image::Handle;
use qrcode::{Color, QrCode};

/// Pixels per module.
const SCALE: usize = 6;
/// Modules of white around the code (the standard asks for four).
const QUIET: usize = 3;

/// The QR code of `text` as black modules on white: side length in modules (with the quiet
/// zone) and one flag per module, row by row, `true` for black.
pub fn modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let side = width + 2 * QUIET;
    let mut out = vec![false; side * side];
    for (i, color) in code.to_colors().into_iter().enumerate() {
        let (x, y) = (i % width + QUIET, i / width + QUIET);
        out[y * side + x] = color == Color::Dark;
    }
    Some((side, out))
}

/// The image of the QR code of `text`.
pub fn image(text: &str) -> Option<Handle> {
    let (side, modules) = modules(text)?;
    let px = side * SCALE;
    let mut rgba = Vec::with_capacity(px * px * 4);
    for y in 0..px {
        for x in 0..px {
            let black = modules[(y / SCALE) * side + x / SCALE];
            let v = if black { 0 } else { 255 };
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let px = u32::try_from(px).ok()?;
    Some(Handle::from_rgba(px, px, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_becomes_a_square_with_finder_patterns() {
        let (side, m) = modules("http://localhost:1411/lc/Q7x2Kd").unwrap();
        assert_eq!(m.len(), side * side);
        // A QR version is 17 + 4 * version modules wide, plus the quiet zone on both sides.
        assert_eq!((side - 2 * QUIET - 17) % 4, 0);
        // The quiet zone is white; the top-left finder pattern starts with a black module.
        assert!(!m[0] && !m[QUIET]);
        assert!(m[QUIET * side + QUIET]);
        // Seven black modules in the first row of the finder pattern.
        assert!((0..7).all(|x| m[QUIET * side + QUIET + x]));
    }

    #[test]
    fn longer_text_makes_a_bigger_code_and_too_much_text_none() {
        let small = modules("a").unwrap().0;
        let big = modules(&"x".repeat(200)).unwrap().0;
        assert!(big > small);
        assert!(modules(&"x".repeat(5000)).is_none());
    }
}
