// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! A small dialog standing beside what was pressed to open it, as in the web app. A widget of its
//! own, because where the card goes depends on how big it turns out to be.

use std::cell::Cell;

use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Layout, Shell, layout, mouse, overlay, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector};

use super::El;
use crate::app::Msg;

/// The card's distance from the point, to its side and above it.
const GAP: f32 = 16.0;
const RISE: f32 = 20.0;
/// What is kept free at the window's edges.
const EDGE: f32 = 8.0;

thread_local! {
    static AT: Cell<Option<Point>> = const { Cell::new(None) };
}

/// Draws a dialog with the place it opened at, so that `modal` need not be told by each of them.
pub(super) fn opened_at<T>(at: Option<Point>, draw: impl FnOnce() -> T) -> T {
    AT.set(at);
    let drawn = draw();
    AT.set(None);
    drawn
}

/// The place of the dialog being drawn, if it stands beside something.
pub(crate) fn current() -> Option<Point> {
    AT.get()
}

/// The top left corner of a card of size `card` opened at `at`: right of the point, or else left
/// of it, and always whole in the window. `None` when neither side has room: it goes in the
/// middle then.
fn place(at: Point, card: Size, window: Size) -> Option<Point> {
    let right = at.x + GAP;
    let left = at.x - GAP - card.width;
    let x = if right + card.width + EDGE <= window.width {
        right
    } else if left >= EDGE {
        left
    } else {
        return None;
    };
    let y = (at.y - RISE)
        .min(window.height - EDGE - card.height)
        .max(EDGE);
    Some(Point::new(x, y))
}

/// Whether a card this wide can stand beside `at`: it depends on the widths only. Where it can't,
/// the dialog is an ordinary one in the middle.
pub(crate) fn has_room(at: Point, width: f32, window: f32) -> bool {
    let card = Size::new(width, 0.0);
    place(at, card, Size::new(window, 0.0)).is_some()
}

/// `card` beside `at`, in a layer as big as the window.
pub(crate) fn beside<'a>(card: El<'a>, at: Point) -> El<'a> {
    Element::new(Near { card, at })
}

struct Near<'a> {
    card: El<'a>,
    at: Point,
}

impl Widget<Msg, Theme, Renderer> for Near<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.card)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.card));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let window = limits.max();
        let room = Size::new(window.width - 2.0 * EDGE, window.height - 2.0 * EDGE);
        let card = self.card.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, room),
        );
        let size = card.size();
        let corner = place(self.at, size, window).unwrap_or(Point::new(
            (window.width - size.width) / 2.0,
            (window.height - size.height) / 2.0,
        ));
        layout::Node::with_children(window, vec![card.move_to(corner)])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            self.card.as_widget_mut().operate(
                &mut tree.children[0],
                layout.child(0),
                renderer,
                operation,
            );
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        viewport: &Rectangle,
    ) {
        self.card.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout.child(0),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.card.as_widget().mouse_interaction(
            &tree.children[0],
            layout.child(0),
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.card.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout.child(0),
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Msg, Theme, Renderer>> {
        self.card.as_widget_mut().overlay(
            &mut tree.children[0],
            layout.child(0),
            renderer,
            viewport,
            translation,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Size = Size::new(1280.0, 800.0);
    const CARD: Size = Size::new(420.0, 300.0);

    #[test]
    fn right_of_the_press_and_a_little_above() {
        let at = place(Point::new(100.0, 200.0), CARD, WINDOW);
        assert_eq!(at, Some(Point::new(116.0, 180.0)));
    }

    #[test]
    fn left_of_it_near_the_right_edge() {
        let at = place(Point::new(1200.0, 200.0), CARD, WINDOW);
        assert_eq!(at, Some(Point::new(1200.0 - 16.0 - 420.0, 180.0)));
    }

    #[test]
    fn whole_on_the_screen_at_the_top_and_bottom() {
        let low = place(Point::new(100.0, 790.0), CARD, WINDOW);
        assert_eq!(low, Some(Point::new(116.0, 800.0 - 8.0 - 300.0)));
        let high = place(Point::new(100.0, 2.0), CARD, WINDOW);
        assert_eq!(high, Some(Point::new(116.0, 8.0)));
    }

    #[test]
    fn in_the_middle_when_neither_side_has_room() {
        let narrow = Size::new(700.0, 800.0);
        assert_eq!(place(Point::new(350.0, 200.0), CARD, narrow), None);
        assert!(!has_room(Point::new(350.0, 200.0), 420.0, 700.0));
        assert!(has_room(Point::new(100.0, 200.0), 420.0, 700.0));
    }
}
