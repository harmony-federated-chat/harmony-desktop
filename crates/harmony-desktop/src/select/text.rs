// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! A piece of message text as a widget: iced's `rich_text`, and in addition it draws the part of
//! it that is marked and tells the [`super::area`] around it what it holds and where.

use std::ops::Range;

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::graphics::text::cosmic_text::{Affinity, Cursor};
use iced::advanced::text::{Paragraph as _, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, layout, mouse, renderer, text};
use iced::widget::text::{LineHeight, Shaping, Span, Wrapping};
use iced::{
    Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme, Vector,
    alignment,
};

use super::{Instead, Piece};
use crate::app::Msg;
use crate::backend::MessageId;
use crate::mdview::MdLink;
use crate::view::El;

type Sp = Span<'static, MdLink, Font>;

/// Where a piece belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub message: MessageId,
    /// The mark of the list item that starts with this piece.
    pub lead: String,
    /// Goes on in the line of the piece before it.
    pub glue: bool,
}

/// What a piece keeps between frames; the area reaches it through a widget operation.
pub struct State {
    info: Info,
    spans: Vec<Sp>,
    paragraph: Paragraph,
    /// A picture: the spans are the words it stands for.
    picture: bool,
    hovered: Option<usize>,
    link_pressed: Option<usize>,
    /// The last press of the mouse went down on this piece.
    pub pressed: bool,
    pub marked: Range<usize>,
}

impl State {
    fn new(info: Info) -> Self {
        Self {
            info,
            spans: vec![],
            paragraph: Paragraph::default(),
            picture: false,
            hovered: None,
            link_pressed: None,
            pressed: false,
            marked: 0..0,
        }
    }

    /// Sets what is marked. A press that marks opens no link.
    pub fn mark(&mut self, marked: Range<usize>) {
        if !marked.is_empty() {
            self.link_pressed = None;
        }
        self.marked = marked;
        self.pressed = false;
    }

    pub fn paragraph(&self) -> Option<Paragraph> {
        (!self.picture).then(|| self.paragraph.clone())
    }

    pub fn piece(&self) -> Piece {
        let mut text = String::new();
        let mut instead = vec![];
        for s in &self.spans {
            let start = text.len();
            text.push_str(&s.text);
            if self.picture {
                instead.push((start..text.len(), Instead::Words(s.text.to_string())));
            } else if let Some(MdLink::Spoiler(n)) = s.link {
                instead.push((start..text.len(), Instead::Spoiler(n)));
            }
        }
        Piece {
            message: self.info.message.clone(),
            lead: self.info.lead.clone(),
            glue: self.info.glue,
            text,
            instead,
        }
    }

    /// The marked ranges to draw: not on hidden spoilers, whose text is only hidden by having the
    /// colour of its background.
    fn shown_marks(&self) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = vec![];
        let mut at = 0;
        for s in &self.spans {
            let end = at + s.text.len();
            let r = self.marked.start.max(at)..self.marked.end.min(end);
            if r.start < r.end && !matches!(s.link, Some(MdLink::Spoiler(_))) {
                match out.last_mut() {
                    Some(last) if last.end == r.start => last.end = r.end,
                    _ => out.push(r),
                }
            }
            at = end;
        }
        out
    }
}

/// The byte where each line of `paragraph` starts in its whole text. The text engine keeps lines
/// without the sign that ends them.
fn line_starts(paragraph: &Paragraph, text: &str) -> Vec<usize> {
    let mut at = 0;
    paragraph
        .buffer()
        .lines
        .iter()
        .map(|l| {
            let start = at.min(text.len());
            at = start + l.text().len();
            at += text
                .get(at..)
                .and_then(|t| t.chars().next())
                .map_or(0, char::len_utf8);
            start
        })
        .collect()
}

/// The byte of `text` nearest to `p`, a point relative to the paragraph.
pub fn hit(paragraph: &Paragraph, text: &str, p: Point) -> usize {
    if p.y < 0.0 {
        return 0;
    }
    if p.y >= paragraph.min_bounds().height {
        return text.len();
    }
    let Some(cursor) = paragraph.buffer().hit(p.x, p.y) else {
        return 0;
    };
    let start = line_starts(paragraph, text)
        .get(cursor.line)
        .copied()
        .unwrap_or(0);
    let at = (start + cursor.index).min(text.len());
    (0..=at)
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0)
}

/// Where the bytes `range` of `text` are drawn, relative to the paragraph.
pub fn boxes(paragraph: &Paragraph, text: &str, range: &Range<usize>) -> Vec<Rectangle> {
    /// The width that shows a marked empty line.
    const EMPTY: f32 = 6.0;
    let starts = line_starts(paragraph, text);
    let mut out = vec![];
    for run in paragraph.buffer().layout_runs() {
        let start = starts.get(run.line_i).copied().unwrap_or(0);
        let end = start + run.text.len();
        if range.start > end || range.end < start {
            continue;
        }
        let from = range.start.saturating_sub(start);
        let to = range.end.min(end) - start;
        let (x, w) = if run.glyphs.is_empty() {
            if range.end <= start {
                continue;
            }
            (0.0, EMPTY)
        } else {
            let cursor = |i, a| Cursor::new_with_affinity(run.line_i, i, a);
            match run.highlight(cursor(from, Affinity::After), cursor(to, Affinity::Before)) {
                Some(xw) if xw.1 > 0.0 => xw,
                _ => continue,
            }
        };
        out.push(Rectangle::new(
            Point::new(x, run.line_top),
            Size::new(w, run.line_height),
        ));
    }
    out
}

/// Message text.
pub struct Text {
    info: Info,
    spans: Vec<Sp>,
    size: Pixels,
    line_height: LineHeight,
    font: Font,
    wrapping: Wrapping,
    mark: Color,
    on_link: fn(&MessageId, MdLink) -> Msg,
}

impl Text {
    pub fn new(
        info: Info,
        spans: Vec<Sp>,
        size: f32,
        mark: Color,
        on_link: fn(&MessageId, MdLink) -> Msg,
    ) -> Self {
        Self {
            info,
            spans,
            size: size.into(),
            line_height: LineHeight::default(),
            font: crate::fonts::SANS,
            wrapping: Wrapping::WordOrGlyph,
            mark,
            on_link,
        }
    }

    pub fn line_height(mut self, h: LineHeight) -> Self {
        self.line_height = h;
        self
    }

    pub fn font(mut self, font: Font) -> Self {
        self.font = font;
        self
    }

    /// The backgrounds, underlines and strikethroughs of the spans.
    fn draw_spans(&self, state: &State, renderer: &mut Renderer, color: Color, shift: Vector) {
        for (i, span) in self.spans.iter().enumerate() {
            let line = span.underline || state.hovered == Some(i);
            if span.highlight.is_none() && !line && !span.strikethrough {
                continue;
            }
            let regions = state.paragraph.span_bounds(i);
            if let Some(h) = span.highlight {
                for b in &regions {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: Rectangle::new(
                                b.position() - Vector::new(span.padding.left, span.padding.top),
                                b.size() + Size::new(span.padding.x(), span.padding.y()),
                            ) + shift,
                            border: h.border,
                            ..renderer::Quad::default()
                        },
                        h.background,
                    );
                }
            }
            let size = span.size.unwrap_or(self.size).0;
            let height = span
                .line_height
                .unwrap_or(self.line_height)
                .to_absolute(Pixels(size))
                .0;
            let base = size + (height - size) / 2.0;
            let mut stroke = |up: f32| {
                for b in &regions {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: Rectangle::new(
                                b.position() + Vector::new(0.0, base - up) + shift,
                                Size::new(b.width, 1.0),
                            ),
                            ..renderer::Quad::default()
                        },
                        span.color.unwrap_or(color),
                    );
                }
            };
            if line {
                stroke(size * 0.08);
            }
            if span.strikethrough {
                stroke(size / 2.0);
            }
        }
    }
}

impl Widget<Msg, Theme, Renderer> for Text {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::new(self.info.clone()))
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.info != self.info {
            *state = State::new(self.info.clone());
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        layout::sized(limits, Length::Shrink, Length::Shrink, |limits| {
            let bounds = limits.max();
            fn as_text<T>(w: &Text, content: T, bounds: Size) -> text::Text<T, Font> {
                text::Text {
                    content,
                    bounds,
                    size: w.size,
                    line_height: w.line_height,
                    font: w.font,
                    align_x: text::Alignment::Default,
                    align_y: alignment::Vertical::Top,
                    shaping: Shaping::Advanced,
                    wrapping: w.wrapping,
                }
            }
            if state.spans == self.spans && !state.picture {
                match state.paragraph.compare(as_text(self, (), bounds)) {
                    text::Difference::None => {}
                    text::Difference::Bounds => state.paragraph.resize(bounds),
                    text::Difference::Shape => {
                        state.paragraph =
                            Paragraph::with_spans(as_text(self, self.spans.as_slice(), bounds));
                    }
                }
            } else {
                state.paragraph =
                    Paragraph::with_spans(as_text(self, self.spans.as_slice(), bounds));
                state.spans.clone_from(&self.spans);
                state.picture = false;
                state.hovered = None;
                state.mark(0..0);
            }
            state.paragraph.min_bounds()
        })
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.custom(None, layout.bounds(), tree.state.downcast_mut::<State>());
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        defaults: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if !bounds.intersects(viewport) {
            return;
        }
        let state = tree.state.downcast_ref::<State>();
        let shift = bounds.position() - Point::ORIGIN;
        self.draw_spans(state, renderer, defaults.text_color, shift);
        if !state.marked.is_empty() {
            let text: String = self.spans.iter().map(|s| s.text.as_ref()).collect();
            for r in state.shown_marks() {
                for b in boxes(&state.paragraph, &text, &r) {
                    fill(renderer, b + shift, self.mark);
                }
            }
        }
        renderer.fill_paragraph(
            &state.paragraph,
            bounds.position(),
            defaults.text_color,
            *viewport,
        );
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
        let state = tree.state.downcast_mut::<State>();
        let over = cursor.position_in(layout.bounds());
        let hovered = over
            .and_then(|p| state.paragraph.hit_span(p))
            .filter(|i| self.spans.get(*i).is_some_and(|s| s.link.is_some()));
        if hovered != state.hovered {
            state.hovered = hovered;
            shell.request_redraw();
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                state.pressed = over.is_some();
                state.link_pressed = hovered;
                if hovered.is_some() {
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(i) = state.link_pressed.take()
                    && hovered == Some(i)
                    && let Some(link) = self.spans.get(i).and_then(|s| s.link.clone())
                {
                    shell.publish((self.on_link)(&self.info.message, link));
                }
            }
            _ => {}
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
        if !cursor.is_over(layout.bounds()) {
            mouse::Interaction::None
        } else if tree.state.downcast_ref::<State>().hovered.is_some() {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::Text
        }
    }
}

impl From<Text> for El<'static> {
    fn from(t: Text) -> Self {
        Element::new(t)
    }
}

fn fill(renderer: &mut Renderer, bounds: Rectangle, color: Color) {
    renderer.fill_quad(
        renderer::Quad {
            bounds,
            ..renderer::Quad::default()
        },
        color,
    );
}

/// A picture in the text (a custom emoji), marked as a whole and copied as `words`.
pub struct Picture {
    info: Info,
    words: String,
    content: El<'static>,
    mark: Color,
}

impl Picture {
    pub fn new(info: Info, words: String, content: El<'static>, mark: Color) -> Self {
        Self {
            info,
            words,
            content,
            mark,
        }
    }

    fn fresh(&self) -> State {
        State {
            spans: vec![Span::new(self.words.clone())],
            picture: true,
            ..State::new(self.info.clone())
        }
    }
}

/// Apart from [`State`], so a picture never takes over the state of a text.
struct PictureState(State);

impl Widget<Msg, Theme, Renderer> for Picture {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PictureState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(PictureState(self.fresh()))
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        let state = &mut tree.state.downcast_mut::<PictureState>().0;
        if state.info != self.info || state.spans[0].text != self.words {
            *state = self.fresh();
        }
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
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
        _renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = &mut tree.state.downcast_mut::<PictureState>().0;
        operation.custom(None, layout.bounds(), state);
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
        // Over the picture, which would hide it.
        if !(tree.state.downcast_ref::<PictureState>().0.marked).is_empty() {
            let bounds = layout.bounds();
            renderer.with_layer(bounds, |renderer| fill(renderer, bounds, self.mark));
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        _shell: &mut Shell<'_, Msg>,
        _viewport: &Rectangle,
    ) {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            tree.state.downcast_mut::<PictureState>().0.pressed = cursor.is_over(layout.bounds());
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }
}

impl From<Picture> for El<'static> {
    fn from(p: Picture) -> Self {
        Element::new(p)
    }
}
