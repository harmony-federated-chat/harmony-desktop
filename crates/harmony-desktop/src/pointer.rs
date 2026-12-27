// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Where the pointer is and how big the window is, for things that open where the user clicked.
//! Kept in statics, updated from the event listener without a message, because pointer moves are
//! frequent and nothing needs to redraw for them.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use iced::{Point, Size};

static POINTER: Mutex<Point> = Mutex::new(Point::ORIGIN);
static WINDOW: Mutex<Size> = Mutex::new(Size::new(1280.0, 800.0));

pub fn moved(p: Point) {
    *POINTER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = p;
}

pub fn resized(s: Size) {
    *WINDOW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = s;
}

pub fn position() -> Point {
    *POINTER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn window() -> Size {
    *WINDOW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// After this a press and a dialog have nothing to do with each other.
const FRESH: Duration = Duration::from_secs(10);

static PRESS: Mutex<Option<(Point, Instant)>> = Mutex::new(None);

fn press() -> std::sync::MutexGuard<'static, Option<(Point, Instant)>> {
    PRESS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A button went down where the pointer is.
pub fn pressed() {
    *press() = Some((position(), Instant::now()));
}

/// A shortcut was used: what was pressed before has nothing to do with what opens now.
pub fn forget_press() {
    *press() = None;
}

/// Where the last press was, if it was just now: an answer from the server may lie between a
/// press and its dialog, but not for long.
pub fn last_press() -> Option<Point> {
    press()
        .filter(|(_, when)| when.elapsed() <= FRESH)
        .map(|(at, _)| at)
}

/// Where a card of `width` opened at `at` goes in a window of `window`, as padding from the
/// window's edges: beside the point (right of it, or left when there is no room), and below it in
/// the top half of the window or above it in the bottom half. Returns `(left, top, bottom,
/// max_height)`; one of `top` and `bottom` is 0, meaning the card hangs from the other.
pub fn place(at: Point, width: f32, window: Size) -> (f32, f32, f32, f32) {
    const GAP: f32 = 16.0;
    const EDGE: f32 = 8.0;
    let left = if at.x + GAP + width <= window.width - EDGE {
        at.x + GAP
    } else {
        (at.x - GAP - width).max(EDGE)
    };
    if at.y < window.height / 2.0 {
        let top = (at.y - 40.0).max(EDGE);
        (left, top, 0.0, (window.height - top - EDGE).max(120.0))
    } else {
        let bottom = (window.height - at.y - 40.0).max(EDGE);
        (
            left,
            0.0,
            bottom,
            (window.height - bottom - EDGE).max(120.0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: Size = Size::new(1280.0, 800.0);

    #[test]
    fn a_card_opens_right_of_and_below_a_click_in_the_top_left() {
        let (left, top, bottom, max) = place(Point::new(100.0, 120.0), 380.0, W);
        assert_eq!((left, top, bottom), (116.0, 80.0, 0.0));
        assert_eq!(max, 800.0 - 80.0 - 8.0);
    }

    #[test]
    fn near_the_right_edge_it_opens_to_the_left() {
        let (left, ..) = place(Point::new(1200.0, 100.0), 380.0, W);
        assert_eq!(left, 1200.0 - 16.0 - 380.0);
    }

    #[test]
    fn in_the_bottom_half_it_opens_above_the_click() {
        let (_, top, bottom, _) = place(Point::new(100.0, 700.0), 380.0, W);
        assert_eq!((top, bottom), (0.0, 800.0 - 700.0 - 40.0));
    }

    #[test]
    fn it_stays_inside_a_small_window() {
        let small = Size::new(300.0, 200.0);
        let (left, top, bottom, max) = place(Point::new(150.0, 190.0), 380.0, small);
        assert_eq!(left, 8.0);
        assert_eq!(top, 0.0);
        assert_eq!(bottom, 8.0);
        assert_eq!(max, 184.0);
    }
}
