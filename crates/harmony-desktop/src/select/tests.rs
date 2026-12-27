// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::collections::HashSet;

use iced::advanced::renderer::Headless;
use iced::advanced::{clipboard, mouse};
use iced::keyboard::{self, Key, Modifiers, key::Physical};
use iced::widget::{column, scrollable};
use iced::{Event, Pixels, Point, Rectangle, Renderer, Size};
use iced_runtime::user_interface::{Cache, UserInterface};

use super::*;
use crate::app::Msg;
use crate::view::El;

fn piece(message: &str, text: &str) -> Piece {
    Piece {
        message: MessageId::new(message),
        lead: String::new(),
        glue: false,
        text: text.to_owned(),
        instead: vec![],
    }
}

fn at(piece: usize, at: usize) -> Place {
    Place { piece, at }
}

fn take(pieces: &[Piece], from: Place, to: Place) -> String {
    let parts = copied(pieces, &ranges(pieces, from, to));
    joined(&parts, &|id| Some(format!("by {}", &id.0[..1])))
}

#[test]
fn a_part_of_one_text_is_copied_as_it_is() {
    let p = [piece("a1", "one two three")];
    assert_eq!(take(&p, at(0, 4), at(0, 7)), "two");
    assert_eq!(take(&p, at(0, 4), at(0, 4)), "");
}

#[test]
fn blocks_are_lines_and_pieces_of_one_line_are_not() {
    let glued = Piece {
        glue: true,
        ..piece("a1", "smile")
    };
    let p = [piece("a1", "one "), glued, piece("a1", "code\nmore")];
    assert_eq!(take(&p, at(0, 1), at(2, 9)), "ne smile\ncode\nmore");
}

#[test]
fn an_empty_end_of_the_range_adds_no_line() {
    let p = [piece("a1", "one"), piece("a1", "two"), piece("b1", "x")];
    assert_eq!(take(&p, at(0, 3), at(2, 0)), "two");
}

#[test]
fn list_marks_come_with_whole_items_only() {
    let item = |lead: &str, text| Piece {
        lead: lead.to_owned(),
        ..piece("a1", text)
    };
    let p = [item("• ", "one"), item("  1. ", "two")];
    assert_eq!(take(&p, at(0, 0), at(1, 3)), "• one\n  1. two");
    assert_eq!(take(&p, at(0, 1), at(1, 3)), "ne\n  1. two");
    assert_eq!(take(&p, at(0, 0), at(0, 3)), "one");
}

#[test]
fn several_messages_have_the_names_of_who_wrote_them_once() {
    let p = [piece("a1", "one"), piece("a2", "two"), piece("b1", "three")];
    assert_eq!(take(&p, at(0, 1), at(2, 2)), "by a\nne\ntwo\n\nby b\nth");
}

#[test]
fn a_hidden_spoiler_is_never_copied_and_an_emoji_by_its_name() {
    let mut p = piece("a1", "a secret word b");
    p.instead = vec![(2..9, Instead::Spoiler(0)), (9..13, Instead::Spoiler(0))];
    let p = [p];
    assert_eq!(take(&p, at(0, 0), at(0, 15)), "a ▮▮▮ b");
    assert_eq!(take(&p, at(0, 4), at(0, 6)), "▮▮▮");
    // A click for a word marks the whole hidden run.
    assert_eq!(unit(&p, at(0, 4), Unit::Word), (at(0, 2), at(0, 9)));
    let mut e = piece("a1", ":crab:");
    e.instead = vec![(0..6, Instead::Words(":crab:".into()))];
    assert_eq!(take(&[e], at(0, 0), at(0, 6)), ":crab:");
}

#[test]
fn words_are_found_at_every_place_in_them() {
    let text = "Don't go, blåbær_1 … 👨‍👩‍👧!";
    let get = |i| &text[word(text, i)];
    assert_eq!(get(0), "Don't");
    assert_eq!(get(3), "Don't");
    assert_eq!(get(5), "Don't", "the end of a word belongs to it");
    assert_eq!(get(6), "go");
    assert_eq!(get(10), "blåbær_1");
    assert_eq!(get(text.find('👨').unwrap()), "👨‍👩‍👧!");
    assert_eq!(word("", 0), 0..0);
    assert_eq!(&"a b"[word("a b", 3)], "b");
}

#[test]
fn a_paragraph_is_all_pieces_of_its_line() {
    let glued = Piece {
        glue: true,
        ..piece("a1", "two")
    };
    let p = [
        piece("a1", "x"),
        piece("a1", "one "),
        glued,
        piece("a1", "y"),
    ];
    assert_eq!(unit(&p, at(2, 1), Unit::Paragraph), (at(1, 0), at(2, 3)));
}

#[test]
fn a_spot_is_found_again_when_older_messages_came() {
    let p = [piece("a1", "one"), piece("a1", "two"), piece("b1", "x")];
    let s = spot(&p, at(1, 2));
    let mut more = vec![piece("z1", "old")];
    more.extend(p.iter().cloned());
    assert_eq!(place(&more, &s), Some(at(2, 2)));
    assert_eq!(place(&more[..2], &s), None, "its block is gone");
    assert_eq!(place(&p[2..], &s), None, "its message is gone");
}

// ---- with real widgets ----

const VIEW: Size = Size::new(400.0, 200.0);

struct Screen {
    marking: Marking,
    messages: Vec<(MessageId, String)>,
    revealed: HashSet<(MessageId, usize)>,
    renderer: Renderer,
    cache: Option<Cache>,
    pointer: Point,
    out: Vec<Msg>,
    /// A button with no text under the messages, as the "..." of a message is one.
    button: bool,
}

impl Screen {
    fn new(messages: &[(&str, &str)]) -> Self {
        let renderer = futures_block(<Renderer as Headless>::new(
            crate::fonts::SANS,
            Pixels(15.0),
            Some("tiny-skia"),
        ))
        .expect("the software renderer");
        let mut s = Self {
            marking: Marking::default(),
            messages: messages
                .iter()
                .map(|(id, t)| (MessageId::new(*id), (*t).to_owned()))
                .collect(),
            revealed: HashSet::new(),
            renderer,
            cache: Some(Cache::default()),
            pointer: Point::ORIGIN,
            out: vec![],
            button: false,
        };
        s.frame();
        s
    }

    fn with<T>(
        &mut self,
        f: impl FnOnce(
            &mut UserInterface<'_, Msg, iced::Theme, Renderer>,
            &mut Renderer,
            Point,
            &mut Vec<Msg>,
        ) -> T,
    ) -> T {
        let chat = crate::state::Chat::new(crate::mock::seed_user());
        let images = crate::images::ImageCache::default();
        let mut col = column![];
        for (id, content) in &self.messages {
            let ctx = crate::mdview::Ctx {
                chat: &chat,
                nav: crate::state::Nav::Home,
                images: &images,
                message: id,
                pictures: &[],
                mine: false,
                revealed: &self.revealed,
                size: 15.0,
                color: iced::Color::BLACK,
                accent: iced::Color::BLACK,
            };
            col = col.push(crate::mdview::render(&ctx, content));
        }
        if self.button {
            let empty = iced::widget::space().width(VIEW.width).height(40);
            col = col.push(iced::widget::button(empty).padding(0).on_press(Msg::Quit));
        }
        let view: El<'_> = area::area(
            &self.marking,
            "test",
            false,
            |id| Some(id.0.clone()),
            scrollable(col).width(VIEW.width).height(VIEW.height),
        );
        let cache = self.cache.take().unwrap();
        let mut ui = UserInterface::build(view, VIEW, cache, &mut self.renderer);
        let out = f(&mut ui, &mut self.renderer, self.pointer, &mut self.out);
        self.cache = Some(ui.into_cache());
        out
    }

    fn send(&mut self, event: Event) {
        self.with(|ui, renderer, p, out| {
            let _ = ui.update(
                &[event],
                mouse::Cursor::Available(p),
                renderer,
                &mut clipboard::Null,
                out,
            );
        });
    }

    fn frame(&mut self) {
        self.send(Event::Window(iced::window::Event::RedrawRequested(
            std::time::Instant::now(),
        )));
    }

    fn go(&mut self, x: f32, y: f32) {
        self.pointer = Point::new(x, y);
        self.send(Event::Mouse(mouse::Event::CursorMoved {
            position: self.pointer,
        }));
    }

    fn down(&mut self) {
        self.send(Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        )));
        self.frame();
    }

    fn up(&mut self) {
        self.send(Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        )));
        self.frame();
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.go(from.0, from.1);
        self.down();
        self.go(to.0, to.1);
        self.up();
    }

    fn key(&mut self, c: &str, modifiers: Modifiers) {
        let key = Key::Character(c.into());
        self.send(Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        }));
    }

    fn marked(&self) -> Option<String> {
        self.marking.text()
    }

    /// The marked parts that are drawn, and whether text is laid out where the pointer is.
    fn drawn(&mut self) -> Vec<Range<usize>> {
        struct Drawn(Vec<Range<usize>>);
        impl iced::advanced::widget::Operation for Drawn {
            fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation)) {
                f(self);
            }
            fn custom(
                &mut self,
                _: Option<&iced::advanced::widget::Id>,
                _: Rectangle,
                state: &mut dyn std::any::Any,
            ) {
                if let Some(s) = state.downcast_ref::<text::State>() {
                    self.0.push(s.marked.clone());
                }
            }
        }
        let mut op = Drawn(vec![]);
        self.with(|ui, renderer, _, _| ui.operate(renderer, &mut op));
        op.0
    }
}

fn futures_block<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn a_drag_marks_across_blocks_and_messages_and_ctrl_c_copies_it() {
    let mut s = Screen::new(&[("ada", "first\n\n- item"), ("mira", "second")]);
    s.drag((0.0, 5.0), (399.0, 199.0));
    assert_eq!(
        s.marked().as_deref(),
        Some("ada\nfirst\n• item\n\nmira\nsecond")
    );
    assert_eq!(s.drawn(), [0..5, 0..4, 0..6]);
    s.key("c", Modifiers::COMMAND);
    assert!(matches!(&s.out[..], [Msg::CopyText(t)] if t.ends_with("second")));
    // Upwards it is the same range.
    s.drag((399.0, 199.0), (0.0, 5.0));
    assert!(s.marked().unwrap().starts_with("ada\nfirst\n"));
}

#[test]
fn nothing_marked_leaves_ctrl_c_to_the_text_field_and_a_newer_selection_there_wins() {
    let mut s = Screen::new(&[("a", "first words")]);
    s.key("c", Modifiers::COMMAND);
    assert!(s.out.is_empty());
    s.drag((0.0, 5.0), (399.0, 5.0));
    assert!(s.marked().is_some());
    s.key("a", Modifiers::COMMAND);
    assert_eq!(s.marked(), None);
    s.key("c", Modifiers::COMMAND);
    assert!(s.out.is_empty());
}

#[test]
fn a_press_elsewhere_takes_the_marking_away() {
    let mut s = Screen::new(&[("a", "first words")]);
    s.drag((0.0, 5.0), (399.0, 5.0));
    s.go(200.0, 150.0);
    s.down();
    assert_eq!(s.marked(), None);
    assert!(s.drawn().iter().all(Range::is_empty));
}

#[test]
fn a_press_outside_the_list_takes_the_marking_away_and_a_right_click_keeps_it() {
    let mut s = Screen::new(&[("a", "first words")]);
    s.drag((0.0, 5.0), (399.0, 5.0));
    s.send(Event::Mouse(mouse::Event::ButtonPressed(
        mouse::Button::Right,
    )));
    s.frame();
    assert_eq!(s.marked().as_deref(), Some("first words"));
    // In the message box under the list, say.
    s.go(50.0, 500.0);
    s.down();
    assert_eq!(s.marked(), None);
}

#[test]
fn a_press_on_a_button_keeps_the_marking() {
    let mut s = Screen::new(&[("a", "first words")]);
    s.button = true;
    s.frame();
    s.drag((0.0, 5.0), (399.0, 5.0));
    assert_eq!(s.marked().as_deref(), Some("first words"));
    s.go(100.0, 40.0);
    s.down();
    s.up();
    assert!(!s.out.is_empty(), "the button was pressed");
    assert_eq!(s.marked().as_deref(), Some("first words"));
}

#[test]
fn two_presses_mark_a_word_and_three_the_paragraph() {
    let mut s = Screen::new(&[("a", "first words here")]);
    s.go(10.0, 8.0);
    for want in [None, Some("first"), Some("first words here")] {
        s.down();
        s.up();
        assert_eq!(s.marked().as_deref(), want);
    }
}

#[test]
fn a_click_opens_a_link_and_a_drag_from_it_marks() {
    let mut s = Screen::new(&[("a", "https://example.org/a and ||hidden|| more")]);
    s.go(20.0, 8.0);
    s.down();
    s.up();
    assert!(matches!(&s.out[..], [Msg::OpenLink(u)] if u == "https://example.org/a"));
    s.out.clear();
    // Away and back onto the link: still a drag.
    s.go(5.0, 8.0);
    s.down();
    s.go(80.0, 8.0);
    s.go(40.0, 8.0);
    s.up();
    assert!(s.out.is_empty());
    assert!("https://example.org/a".contains(&s.marked().unwrap()));
    s.drag((0.0, 8.0), (399.0, 100.0));
    assert_eq!(
        s.marked().as_deref(),
        Some("https://example.org/a and ▮▮▮ more")
    );
}

#[test]
fn a_spoiler_in_the_label_of_a_link_stays_hidden() {
    let mut s = Screen::new(&[("a", "[||hidden||](https://example.org)")]);
    s.drag((0.0, 8.0), (399.0, 100.0));
    assert_eq!(s.marked().as_deref(), Some("▮▮▮ (https://example.org)"));
}

#[test]
fn code_is_copied_with_its_lines() {
    let mut s = Screen::new(&[("a", "```rust\nfn a() {\n\n    b(\"æ\");\n}\n```\nend")]);
    s.drag((0.0, 0.0), (399.0, 199.0));
    assert_eq!(
        s.marked().as_deref(),
        Some("fn a() {\n\n    b(\"æ\");\n}\nend")
    );
}

#[test]
fn the_marking_stays_when_messages_come_and_goes_when_its_own_change() {
    let mut s = Screen::new(&[("a", "first"), ("b", "second")]);
    s.drag((0.0, 5.0), (399.0, 5.0));
    assert_eq!(s.marked().as_deref(), Some("first"));
    s.messages.insert(0, (MessageId::new("z"), "older".into()));
    s.messages.push((MessageId::new("c"), "newer".into()));
    s.frame();
    assert_eq!(s.marked().as_deref(), Some("first"));
    assert_eq!(s.drawn(), [0..0, 0..5, 0..0, 0..0]);
    s.messages[1].1 = "other".into();
    s.frame();
    assert_eq!(s.marked(), None);
    assert_eq!(s.drawn(), [0..0, 0..0, 0..0, 0..0]);
}

#[test]
fn deleting_the_message_in_the_middle_of_a_drag_ends_it() {
    let mut s = Screen::new(&[("a", "first"), ("b", "second")]);
    s.go(0.0, 5.0);
    s.down();
    s.go(399.0, 5.0);
    s.messages.remove(0);
    s.go(300.0, 6.0);
    assert_eq!(s.marked(), None);
    s.messages.clear();
    s.go(200.0, 6.0);
    s.up();
    assert_eq!(s.marked(), None);
}

#[test]
fn a_drag_past_the_edge_scrolls_and_marks_what_comes() {
    let lines: Vec<(String, String)> = (0..60)
        .map(|i| (format!("m{i}"), format!("line {i}")))
        .collect();
    let lines: Vec<(&str, &str)> = lines.iter().map(|(a, b)| (&**a, &**b)).collect();
    let mut s = Screen::new(&lines);
    s.go(0.0, 5.0);
    s.down();
    s.go(399.0, 260.0);
    let before = s.marked().unwrap().len();
    for _ in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        s.frame();
    }
    assert!(s.marked().unwrap().len() > before);
}

#[test]
fn a_marking_ends_with_the_list_it_is_in() {
    let mut s = Screen::new(&[("a", "first")]);
    s.drag((0.0, 5.0), (399.0, 5.0));
    assert!(s.marked().is_some());
    s.cache = None;
    assert_eq!(s.marked(), None);
}

#[test]
fn boxes_cover_the_marked_part_of_each_line() {
    use iced::advanced::graphics::text::Paragraph;
    use iced::advanced::text::Paragraph as _;
    let content = "ab\n\ncd";
    let p = Paragraph::with_text(iced::advanced::Text {
        content,
        bounds: Size::new(200.0, 200.0),
        size: Pixels(15.0),
        line_height: iced::widget::text::LineHeight::default(),
        font: crate::fonts::SANS,
        align_x: iced::advanced::text::Alignment::Default,
        align_y: iced::alignment::Vertical::Top,
        shaping: iced::widget::text::Shaping::Advanced,
        wrapping: iced::widget::text::Wrapping::Word,
    });
    let all = text::boxes(&p, content, &(0..6));
    assert_eq!(all.len(), 3, "the empty line shows too");
    let part = text::boxes(&p, content, &(1..2));
    assert_eq!(part.len(), 1);
    assert!(part[0].x > 0.0 && part[0].width < all[0].width);
    assert_eq!(
        text::hit(&p, content, Point::new(-5.0, all[2].center_y())),
        4
    );
    assert_eq!(
        text::hit(&p, content, Point::new(100.0, all[0].center_y())),
        2
    );
    assert_eq!(text::hit(&p, content, Point::new(0.0, 500.0)), 6);
}

// ---- in the whole window ----

/// Notes what a text field copies.
#[derive(Default)]
struct Board(Vec<String>);

impl clipboard::Clipboard for Board {
    fn read(&self, _: clipboard::Kind) -> Option<String> {
        None
    }
    fn write(&mut self, _: clipboard::Kind, contents: String) {
        self.0.push(contents);
    }
}

#[test]
fn in_the_app_the_newest_selection_is_copied_and_the_menu_offers_it() {
    use iced::widget::text_editor::{Action, Content};
    const WINDOW: Size = Size::new(1200.0, 800.0);

    /// Where the pieces of text are, unscrolled.
    struct Find(Vec<(String, Rectangle)>);
    impl iced::advanced::widget::Operation for Find {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation)) {
            f(self);
        }
        fn custom(
            &mut self,
            _: Option<&iced::advanced::widget::Id>,
            bounds: Rectangle,
            state: &mut dyn std::any::Any,
        ) {
            if let Some(s) = state.downcast_ref::<text::State>() {
                self.0.push((s.piece().text, bounds));
            }
        }
    }

    let (mut app, community) = crate::wayout::app_tests::app();
    let chat = app.chat.as_mut().unwrap();
    let _ = chat.select_community(&community);
    let channel = chat.current_channel().expect("a channel").clone();
    let emoji = chat.current_expressions().expect("the community's").emoji[0].clone();
    let pictures = format!("look {} there <@u-ada>", emoji.token());
    let message = |id: &str, content: &str| crate::backend::Message {
        dropped_pictures: vec![],
        emoji_pictures: vec![],
        id: MessageId::new(id),
        channel: channel.clone(),
        author: crate::backend::UserId::new("u-ada"),
        content: content.into(),
        timestamp: 1,
        edited: false,
        reply_to: None,
        reactions: vec![],
        attachments: vec![],
        delivery: crate::backend::Delivery::Sent,
        device: None,
        sticker: None,
        thread: None,
        webhook: None,
        command: None,
    };
    let page = crate::backend::MessagePage {
        messages: vec![
            message("1", "first words"),
            message("2", &pictures),
            message("3", "second words"),
        ],
        has_more: false,
    };
    chat.on_page(&channel, page, false);
    app.composer = Content::with_text("a draft");
    app.composer.perform(Action::SelectAll);

    let mut renderer = futures_block(<Renderer as Headless>::new(
        crate::fonts::SANS,
        Pixels(15.0),
        Some("tiny-skia"),
    ))
    .unwrap();
    let mut cache = Some(Cache::default());
    let mut board = Board::default();
    let mut pointer = Point::ORIGIN;
    let mut send = |app: &mut crate::app::App, board: &mut Board, at: Option<Point>, event| {
        if let Some(p) = at {
            pointer = p;
        }
        let mut out = vec![];
        let mut find = Find(vec![]);
        let mut ui = UserInterface::build(
            crate::view::view(app),
            WINDOW,
            cache.take().unwrap(),
            &mut renderer,
        );
        let now = iced::window::Event::RedrawRequested(std::time::Instant::now());
        let _ = ui.update(
            &[event, Event::Window(now)],
            mouse::Cursor::Available(pointer),
            &mut renderer,
            board,
            &mut out,
        );
        ui.operate(&renderer, &mut find);
        cache = Some(ui.into_cache());
        for m in &out {
            let _ = app.update(m.clone());
        }
        (out, find.0)
    };
    let press = |b| Event::Mouse(mouse::Event::ButtonPressed(b));
    let lift = |b| Event::Mouse(mouse::Event::ButtonReleased(b));
    let moved = |position| Event::Mouse(mouse::Event::CursorMoved { position });
    let copy = || {
        let key = Key::Character("c".into());
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::COMMAND,
            text: None,
            repeat: false,
        })
    };
    let main = mouse::Button::Left;

    let (_, found) = send(&mut app, &mut board, None, moved(Point::ORIGIN));
    let spot = |t: &str| found.iter().find(|(x, _)| x == t).expect("the text").1;
    let (a, b) = (spot("first words"), spot("second words"));
    let from = Point::new(a.x + 1.0, a.center_y());
    let to = Point::new(b.x + b.width + 30.0, b.center_y());

    // The press in the message box gives it the keyboard; its own text is marked after that.
    let field = Point::new(600.0, 768.0);
    send(&mut app, &mut board, Some(field), press(main));
    send(&mut app, &mut board, None, lift(main));
    app.composer.perform(Action::SelectAll);
    let (out, _) = send(&mut app, &mut board, None, copy());
    assert_eq!(board.0, ["a draft"]);
    assert!(!out.iter().any(|m| matches!(m, Msg::CopyText(_))));
    board.0.clear();

    send(&mut app, &mut board, Some(from), moved(from));
    send(&mut app, &mut board, None, press(main));
    send(&mut app, &mut board, Some(to), moved(to));
    send(&mut app, &mut board, None, lift(main));
    let marked = app.marking.text().expect("marked");
    let seen = format!(
        "first words\nlook :{}: there @Ada\nsecond words",
        emoji.name
    );
    assert!(marked.ends_with(&seen), "{marked}");
    let (out, _) = send(&mut app, &mut board, None, copy());
    assert!(matches!(&out[..], [Msg::CopyText(t)] if *t == marked));
    assert!(board.0.is_empty(), "the field lost its place");
    assert_eq!(app.copied.as_ref(), Some(&marked));

    // A right click on it opens the menu, with the marking still there.
    send(
        &mut app,
        &mut board,
        Some(from),
        press(mouse::Button::Right),
    );
    assert!(app.message_menu.is_some());
    send(&mut app, &mut board, None, lift(mouse::Button::Right));
    assert_eq!(app.marking.text(), Some(marked));

    // Another channel has nothing marked.
    app.message_menu = None;
    app.chat.as_mut().unwrap().nav = crate::state::Nav::Home;
    send(&mut app, &mut board, None, moved(from));
    assert_eq!(app.marking.text(), None);
}
