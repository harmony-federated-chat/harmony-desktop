// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The arithmetic of the picture viewer (web `logic/zoom.ts`) and what a mouse or fingers on it
//! ask for. Scale 1 is one picture pixel to one screen point, `x` and `y` are how far the
//! picture's middle is from the window's, and points are measured from the window's middle.

use std::time::{Duration, Instant};

use iced::widget::image::Handle;
use iced::{Point, Size, Vector};

use crate::images::Decoded;

pub const MAX_SCALE: f32 = 8.0;
/// One press of + or -.
pub const STEP: f32 = 1.25;
/// Dimmed space kept around a fitted picture, so there is somewhere to press.
pub const MARGIN: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub scale: f32,
    pub x: f32,
    pub y: f32,
}

/// The picture and the room it has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub picture: Size,
    pub room: Size,
}

impl Frame {
    /// As large as fits with [`MARGIN`] around it, but never larger than the picture is.
    pub fn fit_scale(self) -> f32 {
        let width = self.room.width - 2.0 * MARGIN;
        let height = self.room.height - 2.0 * MARGIN;
        if width <= 0.0 || height <= 0.0 {
            return 1.0;
        }
        (width / self.picture.width)
            .min(height / self.picture.height)
            .min(1.0)
    }

    pub fn fitted(self) -> View {
        View {
            scale: self.fit_scale(),
            x: 0.0,
            y: 0.0,
        }
    }

    /// Within fit and 8x, and no further than the picture's edge meeting the window's.
    pub fn clamp(self, view: View) -> View {
        let scale = view.scale.min(MAX_SCALE).max(self.fit_scale());
        let within = |at: f32, side: f32, room: f32| {
            let spare = ((side * scale - room) / 2.0).max(0.0);
            // Adding zero turns -0 into 0.
            at.clamp(-spare, spare) + 0.0
        };
        View {
            scale,
            x: within(view.x, self.picture.width, self.room.width),
            y: within(view.y, self.picture.height, self.room.height),
        }
    }

    /// To `scale`, with the picture's point under `at` staying there (as far as the bounds let
    /// it).
    pub fn zoom_at(self, view: View, scale: f32, at: Point) -> View {
        let to = self.clamp(View { scale, ..view }).scale;
        let k = to / view.scale;
        self.clamp(View {
            scale: to,
            x: at.x - (at.x - view.x) * k,
            y: at.y - (at.y - view.y) * k,
        })
    }

    pub fn pan(self, view: View, by: Vector) -> View {
        self.clamp(View {
            x: view.x + by.x,
            y: view.y + by.y,
            ..view
        })
    }

    /// A double press: from fit to real size (2x when it fits as it is), else back to fit.
    pub fn toggle(self, view: View, at: Point) -> View {
        if !self.is_fit(view) {
            return self.fitted();
        }
        let to = if self.fit_scale() < 1.0 { 1.0 } else { 2.0 };
        self.zoom_at(view, to, at)
    }

    pub fn covers(self, view: View, at: Point) -> bool {
        (at.x - view.x).abs() <= self.picture.width * view.scale / 2.0
            && (at.y - view.y).abs() <= self.picture.height * view.scale / 2.0
    }

    pub fn is_fit(self, view: View) -> bool {
        view.scale <= self.fit_scale() * 1.001
    }
}

/// The open picture's own pixels, at full size. They live as long as the viewer does.
#[derive(Debug, Clone, Default)]
pub enum Full {
    #[default]
    Waiting,
    /// Being decoded off the UI thread.
    Decoding,
    Ready(Handle, Size),
    Failed(String),
}

/// What the viewer shows of its picture.
#[derive(Debug, Clone, Default)]
pub struct Look {
    pub full: Full,
    /// None is fitted, which follows the window's size.
    pub zoom: Option<View>,
    pub room: Size,
}

#[derive(Debug, Clone)]
pub enum ViewerMsg {
    Decoded(String, Result<Decoded, String>),
    /// The size there is for the picture.
    Room(Size),
    Pan(Vector),
    /// By a factor, keeping the point under `at`.
    Zoom(f32, Point),
    /// A double press.
    Toggle(Point),
    Fit,
}

impl Look {
    pub fn frame(&self) -> Option<Frame> {
        match self.full {
            Full::Ready(_, picture) => Some(Frame {
                picture,
                room: self.room,
            }),
            _ => None,
        }
    }

    pub fn view(&self) -> Option<View> {
        let frame = self.frame()?;
        Some(self.zoom.map_or_else(|| frame.fitted(), |v| frame.clamp(v)))
    }

    /// The user's own changes; a decoded picture is [`Look::decoded`].
    pub fn update(&mut self, msg: &ViewerMsg) {
        if let ViewerMsg::Room(room) = *msg {
            self.room = room;
            return;
        }
        let (Some(frame), Some(view)) = (self.frame(), self.view()) else {
            return;
        };
        let to = match *msg {
            ViewerMsg::Pan(by) => frame.pan(view, by),
            ViewerMsg::Zoom(factor, at) => frame.zoom_at(view, view.scale * factor, at),
            ViewerMsg::Toggle(at) => frame.toggle(view, at),
            ViewerMsg::Fit => frame.fitted(),
            ViewerMsg::Room(_) | ViewerMsg::Decoded(..) => return,
        };
        self.zoom = (!frame.is_fit(to)).then_some(to);
    }

    pub fn decoded(&mut self, result: Result<Decoded, String>) {
        self.full = match result {
            Ok(d) => {
                let size = Size::new(d.width as f32, d.height as f32);
                Full::Ready(Handle::from_rgba(d.width, d.height, d.rgba), size)
            }
            Err(e) => Full::Failed(e),
        };
    }
}

/// What a press, a drag or a release asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Pan(Vector),
    /// Two fingers: by `factor` around `from`, and moved `by`.
    Pinch {
        factor: f32,
        from: Point,
        by: Vector,
    },
    /// A double press on the picture.
    Toggle(Point),
    /// A press on the dimmed area.
    Close,
}

/// What the fingers (or the mouse) have done since the first of them went down.
#[derive(Debug, Default)]
pub struct Hand {
    down: Vec<(u64, Point)>,
    start: Point,
    outside: bool,
    moved: bool,
    several: bool,
    last_tap: Option<(Instant, Point)>,
}

impl Hand {
    pub fn is_down(&self) -> bool {
        !self.down.is_empty()
    }

    pub fn dragging(&self) -> bool {
        self.is_down() && self.moved
    }

    pub fn press(&mut self, id: u64, at: Point, on_picture: bool) {
        if self.down.is_empty() {
            (self.start, self.outside) = (at, !on_picture);
            (self.moved, self.several) = (false, false);
        } else {
            self.several = true;
        }
        self.down.retain(|(i, _)| *i != id);
        self.down.push((id, at));
    }

    /// `slop` is how far a press may wander and still be one.
    pub fn motion(&mut self, id: u64, at: Point, slop: f32) -> Option<Act> {
        let i = self.down.iter().position(|(i, _)| *i == id)?;
        let was = self.down[i].1;
        self.down[i].1 = at;
        if self.down.len() == 1 {
            if self.moved {
                return Some(Act::Pan(at - was));
            }
            if at.distance(self.start) <= slop {
                return None;
            }
            self.moved = true;
            return Some(Act::Pan(at - self.start));
        }
        let other = self.down.iter().find(|(i, _)| *i != id)?.1;
        let middle =
            |a: Point, b: Point| Point::new(f32::midpoint(a.x, b.x), f32::midpoint(a.y, b.y));
        let (from, to) = (middle(was, other), middle(at, other));
        let apart = was.distance(other);
        Some(Act::Pinch {
            factor: if apart > 0.0 {
                at.distance(other) / apart
            } else {
                1.0
            },
            from,
            by: to - from,
        })
    }

    pub fn release(&mut self, id: u64, at: Point, on_picture: bool, now: Instant) -> Option<Act> {
        let i = self.down.iter().position(|(i, _)| *i == id)?;
        self.down.remove(i);
        if !self.down.is_empty() || self.moved || self.several {
            return None;
        }
        if self.outside {
            return (!on_picture).then_some(Act::Close);
        }
        let again = self.last_tap.is_some_and(|(then, there)| {
            now.duration_since(then) < Duration::from_millis(350) && at.distance(there) < 30.0
        });
        self.last_tap = (!again).then_some((now, at));
        again.then_some(Act::Toggle(at))
    }

    /// The system took the finger away.
    pub fn cancel(&mut self, id: u64) {
        self.down.retain(|(i, _)| *i != id);
        self.several = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: Size = Size::new(800.0, 600.0);
    const BIG: Frame = Frame {
        picture: Size::new(4000.0, 2000.0),
        room: ROOM,
    };
    const SMALL: Frame = Frame {
        picture: Size::new(100.0, 50.0),
        room: ROOM,
    };

    fn view(scale: f32, x: f32, y: f32) -> View {
        View { scale, x, y }
    }

    #[test]
    fn a_large_picture_fits_and_a_small_one_stays_its_size() {
        assert_eq!(BIG.fit_scale(), (800.0 - 32.0) / 4000.0);
        assert_eq!(SMALL.fitted(), view(1.0, 0.0, 0.0));
        let unmeasured = Frame {
            room: Size::ZERO,
            ..BIG
        };
        assert_eq!(unmeasured.fit_scale(), 1.0);
    }

    #[test]
    fn the_scale_and_the_position_are_bounded() {
        assert_eq!(BIG.clamp(view(0.01, 0.0, 0.0)).scale, BIG.fit_scale());
        assert_eq!(BIG.clamp(view(99.0, 0.0, 0.0)).scale, 8.0);
        // 4000x2000 at 0.25 is 1000x500: 100 to each side, none up or down.
        assert_eq!(BIG.clamp(view(0.25, 500.0, 40.0)), view(0.25, 100.0, 0.0));
        let panned = BIG.pan(view(0.25, 0.0, 0.0), Vector::new(-5000.0, 10.0));
        assert_eq!(panned, view(0.25, -100.0, 0.0));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let at = Point::new(100.0, -50.0);
        assert_eq!(
            BIG.zoom_at(view(1.0, 0.0, 0.0), 2.0, at),
            view(2.0, -100.0, 50.0)
        );
        assert_eq!(BIG.zoom_at(view(2.0, 300.0, 200.0), 0.01, at), BIG.fitted());
    }

    #[test]
    fn a_double_press_goes_to_real_size_and_back() {
        let zoomed = BIG.toggle(BIG.fitted(), Point::new(96.0, 0.0));
        assert_eq!(zoomed.scale, 1.0);
        assert!((zoomed.x - (96.0 - 96.0 / BIG.fit_scale())).abs() < 0.01);
        assert_eq!(BIG.toggle(zoomed, Point::ORIGIN), BIG.fitted());
        assert_eq!(SMALL.toggle(SMALL.fitted(), Point::ORIGIN).scale, 2.0);
    }

    fn click(hand: &mut Hand, at: Point, on: bool, now: Instant) -> Option<Act> {
        hand.press(0, at, on);
        hand.release(0, at, on, now)
    }

    #[test]
    fn only_a_press_outside_the_picture_closes() {
        let (mut hand, now) = (Hand::default(), Instant::now());
        let out = Point::new(300.0, 250.0);
        assert_eq!(click(&mut hand, out, false, now), Some(Act::Close));
        assert_eq!(click(&mut hand, Point::ORIGIN, true, now), None);
    }

    #[test]
    fn a_drag_or_a_pinch_never_closes() {
        let (mut hand, now) = (Hand::default(), Instant::now());
        let (on, out) = (Point::ORIGIN, Point::new(300.0, 250.0));
        // From the picture to outside it.
        hand.press(0, on, true);
        assert_eq!(
            hand.motion(0, out, 4.0),
            Some(Act::Pan(Vector::new(300.0, 250.0)))
        );
        assert_eq!(hand.release(0, out, false, now), None);
        // From outside to outside.
        hand.press(0, out, false);
        hand.motion(0, Point::new(200.0, 250.0), 4.0);
        assert_eq!(hand.release(0, out, false, now), None);
        // Two fingers outside the picture, apart from each other.
        hand.press(1, Point::new(-40.0, 200.0), false);
        hand.press(2, Point::new(40.0, 200.0), false);
        assert_eq!(
            hand.motion(2, Point::new(120.0, 200.0), 10.0),
            Some(Act::Pinch {
                factor: 2.0,
                from: Point::new(0.0, 200.0),
                by: Vector::new(40.0, 0.0),
            })
        );
        assert_eq!(hand.release(1, out, false, now), None);
        assert_eq!(hand.release(2, out, false, now), None);
    }

    #[test]
    fn two_presses_in_a_row_on_the_picture_are_a_double_press() {
        let (mut hand, now) = (Hand::default(), Instant::now());
        let at = Point::new(10.0, 10.0);
        assert_eq!(click(&mut hand, at, true, now), None);
        let soon = now + Duration::from_millis(200);
        assert_eq!(click(&mut hand, at, true, soon), Some(Act::Toggle(at)));
        // The next starts afresh.
        assert_eq!(click(&mut hand, at, true, soon), None);
        let late = soon + Duration::from_secs(1);
        assert_eq!(click(&mut hand, at, true, late), None);
    }
}
