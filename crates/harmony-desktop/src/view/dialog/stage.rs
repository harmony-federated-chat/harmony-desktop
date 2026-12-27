// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Where the viewer draws its picture and takes the wheel, the mouse, fingers and keys.

use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, Widget, image, renderer};
use iced::keyboard::{self, Key, key::Named};
use iced::mouse::{self, Button, ScrollDelta};
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, touch, window,
};

use crate::app::Msg;
use crate::zoom::{Act, Full, Hand, Look, STEP, ViewerMsg};

/// The mouse among the fingers.
const MOUSE: u64 = u64::MAX;

pub(super) struct Stage<'a> {
    look: &'a Look,
}

impl<'a> Stage<'a> {
    pub(super) fn new(look: &'a Look) -> Self {
        Self { look }
    }

    fn on_picture(&self, at: Point) -> bool {
        match (self.look.frame(), self.look.view()) {
            (Some(frame), Some(view)) => frame.covers(view, at),
            _ => false,
        }
    }

    fn act(&self, shell: &mut Shell<'_, Msg>, act: Act) {
        let msgs = match act {
            Act::Pan(by) => vec![ViewerMsg::Pan(by)],
            Act::Pinch { factor, from, by } => {
                vec![ViewerMsg::Zoom(factor, from), ViewerMsg::Pan(by)]
            }
            Act::Toggle(at) => vec![ViewerMsg::Toggle(at)],
            Act::Close => {
                shell.publish(Msg::CloseDialog);
                return;
            }
        };
        for m in msgs {
            shell.publish(Msg::Viewer(m));
        }
    }
}

/// What a key asks of the viewer.
fn key_msg(key: &Key) -> Option<ViewerMsg> {
    let step = 60.0;
    let zoom = |f| ViewerMsg::Zoom(f, Point::ORIGIN);
    let pan = |x, y| ViewerMsg::Pan(Vector::new(x, y));
    Some(match key.as_ref() {
        Key::Character("+" | "=") => zoom(STEP),
        Key::Character("-") => zoom(1.0 / STEP),
        Key::Character("0") => ViewerMsg::Fit,
        Key::Named(Named::ArrowLeft) => pan(step, 0.0),
        Key::Named(Named::ArrowRight) => pan(-step, 0.0),
        Key::Named(Named::ArrowUp) => pan(0.0, step),
        Key::Named(Named::ArrowDown) => pan(0.0, -step),
        _ => return None,
    })
}

impl Widget<Msg, Theme, Renderer> for Stage<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Hand>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Hand::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fill)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let hand = tree.state.downcast_mut::<Hand>();
        let from_middle = |p: Point| Point::ORIGIN + (p - bounds.center());
        // The first frame, and every change of the window's size.
        if bounds.size() != self.look.room
            && matches!(event, Event::Window(window::Event::RedrawRequested(_)))
        {
            shell.publish(Msg::Viewer(ViewerMsg::Room(bounds.size())));
        }
        let (press, moved, release) = match event {
            Event::Mouse(mouse::Event::ButtonPressed(Button::Left)) => {
                (cursor.position_over(bounds).map(|p| (MOUSE, p)), None, None)
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                (None, Some((MOUSE, *position, 4.0)), None)
            }
            Event::Mouse(mouse::Event::ButtonReleased(Button::Left)) => {
                (None, None, cursor.position().map(|p| (MOUSE, p)))
            }
            Event::Touch(touch::Event::FingerPressed { id, position }) => (
                bounds.contains(*position).then_some((id.0, *position)),
                None,
                None,
            ),
            Event::Touch(touch::Event::FingerMoved { id, position }) => {
                (None, Some((id.0, *position, 10.0)), None)
            }
            Event::Touch(touch::Event::FingerLifted { id, position }) => {
                (None, None, Some((id.0, *position)))
            }
            Event::Touch(touch::Event::FingerLost { id, .. }) => {
                hand.cancel(id.0);
                return;
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if let Some(p) = cursor.position_over(bounds) {
                    let by = match *delta {
                        ScrollDelta::Lines { y, .. } => y * 0.2,
                        ScrollDelta::Pixels { y, .. } => y * 0.002,
                    };
                    let zoom = ViewerMsg::Zoom(by.exp(), from_middle(p));
                    shell.publish(Msg::Viewer(zoom));
                    shell.capture_event();
                }
                return;
            }
            // Every key is the viewer's while it is open, or the composer beneath would type.
            // Escape reaches the app all the same.
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                if !(modifiers.control() || modifiers.alt() || modifiers.logo()) {
                    if let Some(m) = key_msg(key) {
                        shell.publish(Msg::Viewer(m));
                    }
                    shell.capture_event();
                }
                return;
            }
            _ => return,
        };
        if let Some((id, p)) = press {
            let at = from_middle(p);
            hand.press(id, at, self.on_picture(at));
            shell.capture_event();
        }
        if let Some((id, p, slop)) = moved
            && let Some(act) = hand.motion(id, from_middle(p), slop)
        {
            self.act(shell, act);
            shell.capture_event();
        }
        if let Some((id, p)) = release {
            let at = from_middle(p);
            if let Some(act) = hand.release(id, at, self.on_picture(at), Instant::now()) {
                self.act(shell, act);
                shell.capture_event();
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if tree.state.downcast_ref::<Hand>().dragging() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let (Full::Ready(handle, picture), Some(view)) = (&self.look.full, self.look.view()) else {
            return;
        };
        let bounds = layout.bounds();
        // Not measured yet: nothing rather than a jump from real size.
        if self.look.room == Size::ZERO {
            return;
        }
        let size = Size::new(picture.width * view.scale, picture.height * view.scale);
        let middle = bounds.center() + Vector::new(view.x, view.y);
        let at = Rectangle::new(
            Point::new(middle.x - size.width / 2.0, middle.y - size.height / 2.0),
            size,
        );
        renderer.with_layer(bounds, |renderer| {
            image::Renderer::draw_image(renderer, image::Image::new(handle.clone()), at, bounds);
        });
    }
}

impl<'a> From<Stage<'a>> for Element<'a, Msg, Theme, Renderer> {
    fn from(stage: Stage<'a>) -> Self {
        Element::new(stage)
    }
}
