// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widget around a scrollable list of messages that marks text in it with the mouse. It
//! reads and sets the pieces of text with widget operations, only while something is pressed or
//! marked.

use std::any::Any;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::widget::operation::{Operation, Scrollable};
use iced::advanced::widget::{Id, Tree, Widget, tree};
use iced::advanced::{Clipboard, Layout, Shell, layout, mouse, overlay, renderer};
use iced::keyboard::{self, key::Named};
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, window};

use super::text::{self, State as TextState};
use super::{Marked, Marking, Piece, Place, Spot, Unit};
use crate::app::Msg;
use crate::backend::MessageId;
use crate::view::El;

/// How far the pointer goes with the button down before that is a drag and not a click.
const DRAG: f32 = 4.0;
/// The strip at the right edge where the scrollbar is.
const SCROLLBAR: f32 = 14.0;

type Name<'a> = Box<dyn Fn(&MessageId) -> Option<String> + 'a>;

pub struct Area<'a> {
    content: El<'a>,
    marking: Marking,
    /// Who wrote a message, for copying from several.
    name: Name<'a>,
    /// Which list this is: another one starts without a marking.
    scope: String,
    /// Whether the list grows from the bottom, which turns the direction of scrolling around.
    from_bottom: bool,
}

/// Lets the text of the messages in `content`, one scrollable list, be marked and copied.
pub fn area<'a>(
    marking: &Marking,
    scope: impl Into<String>,
    from_bottom: bool,
    name: impl Fn(&MessageId) -> Option<String> + 'a,
    content: impl Into<El<'a>>,
) -> El<'a> {
    Element::new(Area {
        content: content.into(),
        marking: marking.clone(),
        name: Box::new(name),
        scope: scope.into(),
        from_bottom,
    })
}

struct Drag {
    unit: Unit,
    anchor: (Spot, Spot),
    origin: Point,
    pointer: Point,
    /// Far enough to mark.
    moved: bool,
    /// When the list was last scrolled because the pointer is past its edge.
    scrolled: Option<Instant>,
}

struct State {
    scope: String,
    owner: Rc<()>,
    drag: Option<Drag>,
    click: Option<mouse::Click>,
    /// Some pieces are drawn as marked.
    drawn: bool,
}

impl State {
    fn new(scope: &str) -> Self {
        Self {
            scope: scope.to_owned(),
            owner: Rc::new(()),
            drag: None,
            click: None,
            drawn: false,
        }
    }
}

/// The pieces of text in the list, in reading order, and how far it is scrolled.
#[derive(Default)]
struct Collect {
    pieces: Vec<Piece>,
    looks: Vec<(Rectangle, Option<Paragraph>)>,
    pressed: bool,
    view: Option<(Rectangle, Vector)>,
}

impl Operation for Collect {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        bounds: Rectangle,
        _content: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        self.view.get_or_insert((bounds, translation));
    }

    fn custom(&mut self, _id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        if let Some(s) = state.downcast_ref::<TextState>() {
            self.pressed |= s.pressed;
            self.pieces.push(s.piece());
            self.looks.push((bounds, s.paragraph()));
        }
    }
}

impl Collect {
    /// The place in the text nearest to `p` on the screen, kept inside what is visible.
    fn nearest(&self, p: Point) -> Option<Place> {
        let mut p = p;
        if let Some((view, translation)) = self.view {
            p.y = p.y.clamp(view.y, (view.y + view.height - 1.0).max(view.y));
            p += translation;
        }
        let off = |a: f32, from: f32, len: f32| (from - a).max(a - (from + len)).max(0.0);
        let far = |b: &Rectangle| (off(p.y, b.y, b.height), off(p.x, b.x, b.width));
        let (piece, (bounds, paragraph)) = self
            .looks
            .iter()
            .enumerate()
            .min_by(|(_, (a, _)), (_, (b, _))| far(a).partial_cmp(&far(b)).expect("numbers"))?;
        let text = &self.pieces[piece].text;
        let at = match paragraph {
            Some(par) => text::hit(par, text, Point::new(p.x - bounds.x, p.y - bounds.y)),
            None if p.x < bounds.center_x() => 0,
            None => text.len(),
        };
        Some(Place { piece, at })
    }
}

/// Tells every piece which part of it is marked.
struct Apply {
    ranges: Vec<(usize, Range<usize>)>,
    piece: usize,
}

impl Operation for Apply {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(s) = state.downcast_mut::<TextState>() {
            // The ranges are of neighbouring pieces, in order.
            let range = self
                .ranges
                .first()
                .and_then(|(first, _)| self.ranges.get(self.piece.checked_sub(*first)?))
                .map_or(0..0, |(_, r)| r.clone());
            s.mark(range);
            self.piece += 1;
        }
    }
}

struct ScrollBy(f32);

impl Operation for ScrollBy {
    fn traverse(&mut self, _operate: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        _translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        state.scroll_by(AbsoluteOffset { x: 0.0, y: self.0 }, bounds, content);
    }
}

impl Area<'_> {
    fn operate_on(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        op: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, op);
    }

    fn collect(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer) -> Collect {
        let mut c = Collect::default();
        self.operate_on(tree, layout, renderer, &mut c);
        c
    }

    fn draw_marks(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        ranges: Vec<(usize, Range<usize>)>,
    ) {
        tree.state.downcast_mut::<State>().drawn = !ranges.is_empty();
        self.operate_on(tree, layout, renderer, &mut Apply { ranges, piece: 0 });
    }

    /// Marks from `from` to `to`.
    fn mark(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        c: &Collect,
        (from, to): (Place, Place),
    ) {
        let owner = Rc::clone(&tree.state.downcast_ref::<State>().owner);
        let ranges = super::ranges(&c.pieces, from, to);
        if ranges.is_empty() {
            self.marking.clear(&owner);
        } else {
            let parts = super::copied(&c.pieces, &ranges);
            self.marking.set(
                &owner,
                Marked {
                    from: super::spot(&c.pieces, from),
                    to: super::spot(&c.pieces, to),
                    text: super::joined(&parts, &self.name),
                    parts,
                },
            );
        }
        self.draw_marks(tree, layout, renderer, ranges);
    }

    /// Marks from where the drag began to where the pointer is.
    fn follow(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer) {
        let c = self.collect(tree, layout, renderer);
        let state = tree.state.downcast_mut::<State>();
        let Some(drag) = &state.drag else {
            return;
        };
        let anchor =
            super::place(&c.pieces, &drag.anchor.0).zip(super::place(&c.pieces, &drag.anchor.1));
        let Some(((a, b), focus)) = anchor.zip(c.nearest(drag.pointer)) else {
            // The message the drag began in is gone.
            state.drag = None;
            self.marking.clear(&state.owner);
            return self.draw_marks(tree, layout, renderer, vec![]);
        };
        let (f, g) = super::unit(&c.pieces, focus, drag.unit);
        self.mark(tree, layout, renderer, &c, (a.min(f), b.max(g)));
    }

    fn unmark(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        shell: &mut Shell<'_, Msg>,
    ) {
        let state = tree.state.downcast_mut::<State>();
        self.marking.clear(&state.owner);
        if state.drawn {
            shell.request_redraw();
        }
        self.draw_marks(tree, layout, renderer, vec![]);
    }

    fn press(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        at: Point,
        shell: &mut Shell<'_, Msg>,
    ) {
        let c = self.collect(tree, layout, renderer);
        // Taken by a button, not by a link in the text: what is marked stays ("Copy selection"
        // is behind one).
        if shell.is_event_captured() && !c.pressed {
            return;
        }
        self.unmark(tree, layout, renderer, shell);
        let Some(p) = c.nearest(at) else {
            return;
        };
        let state = tree.state.downcast_mut::<State>();
        let click = mouse::Click::new(at, mouse::Button::Left, state.click);
        state.click = Some(click);
        let unit = match click.kind() {
            mouse::click::Kind::Single => Unit::Char,
            mouse::click::Kind::Double => Unit::Word,
            mouse::click::Kind::Triple => Unit::Paragraph,
        };
        let (from, to) = super::unit(&c.pieces, p, unit);
        state.drag = Some(Drag {
            unit,
            anchor: (super::spot(&c.pieces, from), super::spot(&c.pieces, to)),
            origin: at,
            pointer: at,
            moved: false,
            scrolled: None,
        });
        if unit != Unit::Char {
            self.mark(tree, layout, renderer, &c, (from, to));
        }
    }

    /// Before a frame: scrolls when a drag is past the edge, and brings the marking in line with
    /// messages that came, went or changed.
    fn frame(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        now: Instant,
        shell: &mut Shell<'_, Msg>,
    ) {
        let state = tree.state.downcast_mut::<State>();
        if let Some(drag) = state.drag.as_mut().filter(|d| d.moved) {
            let b = layout.bounds();
            let past = (drag.pointer.y - b.y).min(0.0) + (drag.pointer.y - b.y - b.height).max(0.0);
            if past == 0.0 {
                drag.scrolled = None;
            } else {
                let passed = drag
                    .scrolled
                    .map_or(0.0, |t| (now - t).as_secs_f32().min(0.1));
                drag.scrolled = Some(now);
                // Faster the farther out the pointer is.
                let by = past.signum() * (past.abs() * 12.0).clamp(120.0, 2400.0) * passed;
                let by = if self.from_bottom { -by } else { by };
                self.operate_on(tree, layout, renderer, &mut ScrollBy(by));
                self.follow(tree, layout, renderer);
                shell.request_redraw();
                return;
            }
        }
        if self.marking.0.borrow().ask {
            let c = self.collect(tree, layout, renderer);
            let mut ids: Vec<&MessageId> = c.pieces.iter().map(|p| &p.message).collect();
            ids.dedup();
            if let [.., from, _, _, to, _] = ids[..] {
                self.marking.0.borrow_mut().ask = false;
                let first = c.pieces.iter().position(|p| p.message == *from);
                let last = c.pieces.iter().rposition(|p| p.message == *to);
                let (a, b) = first.zip(last).expect("they are there");
                let a = super::unit(&c.pieces, Place { piece: a, at: 0 }, Unit::Word).1;
                let b = Place {
                    piece: b,
                    at: c.pieces[b].text.len(),
                };
                return self.mark(tree, layout, renderer, &c, (a, b));
            }
        }
        let state = tree.state.downcast_ref::<State>();
        let Some(m) = self.marking.of(&state.owner) else {
            if state.drawn {
                self.draw_marks(tree, layout, renderer, vec![]);
            }
            return;
        };
        let owner = Rc::clone(&state.owner);
        let c = self.collect(tree, layout, renderer);
        let ranges = super::place(&c.pieces, &m.from)
            .zip(super::place(&c.pieces, &m.to))
            .map(|(a, b)| super::ranges(&c.pieces, a, b))
            .filter(|r| super::copied(&c.pieces, r) == m.parts);
        if ranges.is_none() {
            self.marking.clear(&owner);
            tree.state.downcast_mut::<State>().drag = None;
        }
        self.draw_marks(tree, layout, renderer, ranges.unwrap_or_default());
    }

    /// Ctrl+C copies what is marked. Keys that mark something in a text field take the marking
    /// away: the newest one is what Ctrl+C is about.
    fn key(&self, owner: &Rc<()>, event: &keyboard::Event, shell: &mut Shell<'_, Msg>) {
        let keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            ..
        } = event
        else {
            return;
        };
        let Some(m) = self.marking.of(owner) else {
            return;
        };
        let latin = key.to_latin(*physical_key);
        let command = modifiers.command() && !modifiers.alt();
        if command && !modifiers.shift() && latin == Some('c') {
            shell.publish(Msg::CopyText(m.text));
            shell.capture_event();
        } else if (command && latin == Some('a'))
            || (modifiers.shift()
                && matches!(
                    key,
                    keyboard::Key::Named(
                        Named::ArrowLeft
                            | Named::ArrowRight
                            | Named::ArrowUp
                            | Named::ArrowDown
                            | Named::Home
                            | Named::End
                            | Named::PageUp
                            | Named::PageDown
                    )
                ))
        {
            self.marking.clear(owner);
            shell.request_redraw();
        }
    }
}

impl Widget<Msg, Theme, Renderer> for Area<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::new(&self.scope))
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.scope != self.scope {
            // The marks still drawn go with the next frame.
            let drawn = state.drawn;
            *state = State::new(&self.scope);
            state.drawn = drawn;
        }
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.operate_on(tree, layout, renderer, operation);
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
        let bounds = layout.bounds();
        let mut pressed = None;
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let at = cursor.position_over(bounds);
                // Scrolling to the rest of what is marked keeps it.
                if at.is_none_or(|p| p.x < bounds.x + bounds.width - SCROLLBAR) {
                    tree.state.downcast_mut::<State>().drag = None;
                    // Outside the list there is nothing left to wait for.
                    if at.is_none() {
                        self.unmark(tree, layout, renderer, shell);
                    }
                    pressed = at;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                tree.state.downcast_mut::<State>().drag = None;
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let state = tree.state.downcast_mut::<State>();
                if let Some(drag) = &mut state.drag
                    && let Some(p) = cursor.land().position()
                {
                    drag.pointer = p;
                    drag.moved |= p.distance(drag.origin) >= DRAG;
                    if drag.moved {
                        self.follow(tree, layout, renderer);
                        shell.request_redraw();
                    }
                }
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                self.frame(tree, layout, renderer, *now, shell);
            }
            Event::Keyboard(event) => {
                self.key(&tree.state.downcast_ref::<State>().owner, event, shell);
                if shell.is_event_captured() {
                    return;
                }
            }
            _ => {}
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if let Some(at) = pressed {
            self.press(tree, layout, renderer, at, shell);
            if tree.state.downcast_ref::<State>().drawn {
                shell.request_redraw();
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if state.drag.as_ref().is_some_and(|d| d.moved) {
            return mouse::Interaction::Text;
        }
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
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
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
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
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
