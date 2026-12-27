// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Marking text in the message history with the mouse, and copying it.
//!
//! The text of a message is drawn as pieces ([`text`]): a paragraph, a code block, or a word or
//! picture of a line with custom emoji. An [`area`] around a list of messages turns the mouse
//! into a range over the pieces, tells each piece which part of it is marked, and copies. Nothing
//! of this goes through the app's messages, so dragging only redraws.

pub mod area;
pub mod text;

use std::cell::RefCell;
use std::fmt::Write;
use std::ops::Range;
use std::rc::{Rc, Weak};

use crate::backend::MessageId;

/// What a spoiler that is not revealed is copied as, as in the plain text of a message.
const SPOILER: &str = "▮▮▮";

/// What a run of a piece's text is copied as, when that is not the text itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instead {
    /// A hidden spoiler, with its number in the message.
    Spoiler(usize),
    /// A picture of a custom emoji.
    Words(String),
}

/// One laid out piece of message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub message: MessageId,
    /// The mark of a list item, drawn beside the text.
    pub lead: String,
    /// Goes on in the line of the piece before it.
    pub glue: bool,
    pub text: String,
    /// The runs of `text` that are copied as something else, in order.
    pub instead: Vec<(Range<usize>, Instead)>,
}

/// A place in a list of pieces: the piece, and the byte in its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub piece: usize,
    pub at: usize,
}

/// A place that survives a new layout: the message, the piece's number in it, and the byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    message: MessageId,
    nth: usize,
    at: usize,
}

/// How much a press takes at once: one, two or three clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Char,
    Word,
    Paragraph,
}

pub fn spot(pieces: &[Piece], p: Place) -> Spot {
    let message = &pieces[p.piece].message;
    let nth = pieces[..p.piece]
        .iter()
        .rev()
        .take_while(|x| x.message == *message)
        .count();
    Spot {
        message: message.clone(),
        nth,
        at: p.at,
    }
}

pub fn place(pieces: &[Piece], s: &Spot) -> Option<Place> {
    let piece = pieces.iter().position(|p| p.message == s.message)? + s.nth;
    let p = pieces.get(piece)?;
    (p.message == s.message && p.text.is_char_boundary(s.at)).then_some(Place { piece, at: s.at })
}

#[derive(PartialEq, Clone, Copy)]
enum Class {
    Word,
    Space,
    Other,
}

fn class(c: char) -> Class {
    if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else if c.is_whitespace() {
        Class::Space
    } else {
        Class::Other
    }
}

/// The word at `at`: letters and digits (with the apostrophe of "don't"), or a run of spaces or
/// of other signs.
fn word(text: &str, at: usize) -> Range<usize> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let class_of = |i: usize| {
        let c = chars[i].1;
        let letter = |i: usize| chars.get(i).is_some_and(|(_, c)| class(*c) == Class::Word);
        if matches!(c, '\'' | '’') && i > 0 && letter(i - 1) && letter(i + 1) {
            Class::Word
        } else {
            class(c)
        }
    };
    let Some(last) = chars.len().checked_sub(1) else {
        return 0..0;
    };
    let mut hit = chars.iter().position(|(i, _)| *i >= at).unwrap_or(last);
    // The end of a word belongs to it, as the pointer was on its last letter's right half.
    if hit > 0 && class_of(hit) != Class::Word && class_of(hit - 1) == Class::Word {
        hit -= 1;
    }
    let kind = class_of(hit);
    let mut from = hit;
    while from > 0 && class_of(from - 1) == kind {
        from -= 1;
    }
    let mut to = hit;
    while to < last && class_of(to + 1) == kind {
        to += 1;
    }
    chars[from].0..chars[to].0 + chars[to].1.len_utf8()
}

/// The last piece of the paragraph that `piece` is in.
fn paragraph_end(pieces: &[Piece], piece: usize) -> usize {
    let mut last = piece;
    while pieces.get(last + 1).is_some_and(|p| p.glue) {
        last += 1;
    }
    last
}

/// What a click of `unit` at `p` marks.
pub fn unit(pieces: &[Piece], p: Place, unit: Unit) -> (Place, Place) {
    match unit {
        Unit::Char => (p, p),
        Unit::Word => {
            let piece = &pieces[p.piece];
            let r = match piece.instead.iter().find(|(r, _)| r.contains(&p.at)) {
                Some((r, _)) => r.clone(),
                None => word(&piece.text, p.at),
            };
            (Place { at: r.start, ..p }, Place { at: r.end, ..p })
        }
        Unit::Paragraph => {
            let mut first = p.piece;
            while first > 0 && pieces[first].glue {
                first -= 1;
            }
            let last = paragraph_end(pieces, p.piece);
            (
                Place {
                    piece: first,
                    at: 0,
                },
                Place {
                    piece: last,
                    at: pieces[last].text.len(),
                },
            )
        }
    }
}

/// The marked part of each piece from `from` to `to`, without empty ends.
pub fn ranges(pieces: &[Piece], mut from: Place, mut to: Place) -> Vec<(usize, Range<usize>)> {
    while from.piece < to.piece && from.at == pieces[from.piece].text.len() {
        from = Place {
            piece: from.piece + 1,
            at: 0,
        };
    }
    while from.piece < to.piece && to.at == 0 {
        to = Place {
            piece: to.piece - 1,
            at: pieces[to.piece - 1].text.len(),
        };
    }
    if from >= to {
        return vec![];
    }
    (from.piece..=to.piece)
        .map(|i| {
            let start = if i == from.piece { from.at } else { 0 };
            let end = if i == to.piece {
                to.at
            } else {
                pieces[i].text.len()
            };
            (i, start..end)
        })
        .collect()
}

/// The text of the marked ranges, per message.
pub fn copied(pieces: &[Piece], ranges: &[(usize, Range<usize>)]) -> Vec<(MessageId, String)> {
    let mut out: Vec<(MessageId, String)> = vec![];
    let Some((first, last)) = ranges.first().zip(ranges.last()) else {
        return out;
    };
    // A list mark comes along with a whole item, not with words out of a single one.
    let lead_first = first.1.start == 0 && last.0 > paragraph_end(pieces, first.0);
    let mut spoiler = None;
    for (i, range) in ranges {
        let p = &pieces[*i];
        if out.last().is_none_or(|(m, _)| *m != p.message) {
            out.push((p.message.clone(), String::new()));
            spoiler = None;
        } else if !p.glue {
            out.last_mut().expect("a part").1.push('\n');
            spoiler = None;
        }
        let text = &mut out.last_mut().expect("a part").1;
        if *i != first.0 || lead_first {
            text.push_str(&p.lead);
        }
        let mut at = range.start;
        for (r, instead) in &p.instead {
            if r.end <= range.start || r.start >= range.end {
                continue;
            }
            if r.start > at {
                text.push_str(&p.text[at..r.start]);
                spoiler = None;
            }
            match instead {
                // One spoiler can be many runs (a word in bold): it is hidden as a whole.
                Instead::Spoiler(n) if spoiler == Some(*n) => {}
                Instead::Spoiler(n) => {
                    text.push_str(SPOILER);
                    spoiler = Some(*n);
                }
                Instead::Words(w) => {
                    text.push_str(w);
                    spoiler = None;
                }
            }
            at = r.end;
        }
        if at < range.end {
            text.push_str(&p.text[at..range.end]);
            spoiler = None;
        }
    }
    out
}

/// The text for the clipboard: from several messages, with the name of who wrote them above.
pub fn joined(
    parts: &[(MessageId, String)],
    name: &dyn Fn(&MessageId) -> Option<String>,
) -> String {
    if let [(_, only)] = parts {
        return only.clone();
    }
    let mut out = String::new();
    let mut before = None;
    for (id, text) in parts {
        let who = name(id);
        if !out.is_empty() {
            out.push('\n');
        }
        if let Some(who) = who.as_ref().filter(|_| who != before) {
            if !out.is_empty() {
                out.push('\n');
            }
            let _ = writeln!(out, "{who}");
        }
        out.push_str(text);
        before = who;
    }
    out
}

/// What is marked. There is one for the whole app, so marking in one list of messages takes the
/// marking away from another.
#[derive(Clone, Default)]
pub struct Marking(Rc<RefCell<Inner>>);

#[derive(Default)]
struct Inner {
    /// Lives as long as the list the marking is in is on the screen.
    owner: Weak<()>,
    marked: Option<Marked>,
    ask: Option<(MessageId, MessageId)>,
}

#[derive(Clone)]
struct Marked {
    from: Spot,
    to: Spot,
    parts: Vec<(MessageId, String)>,
    text: String,
}

impl Marking {
    /// The marked text, if something on the screen is marked.
    pub fn text(&self) -> Option<String> {
        let inner = self.0.borrow();
        inner.owner.upgrade()?;
        inner.marked.as_ref().map(|m| m.text.clone())
    }

    /// For screenshots of the mock: marks from the first word of one message to the end of another.
    pub fn ask(&self, from: MessageId, to: MessageId) {
        self.0.borrow_mut().ask = Some((from, to));
    }

    fn of(&self, owner: &Rc<()>) -> Option<Marked> {
        let inner = self.0.borrow();
        if inner.owner.ptr_eq(&Rc::downgrade(owner)) {
            inner.marked.clone()
        } else {
            None
        }
    }

    fn set(&self, owner: &Rc<()>, marked: Marked) {
        let mut inner = self.0.borrow_mut();
        inner.owner = Rc::downgrade(owner);
        inner.marked = Some(marked);
    }

    /// Takes away the marking of `owner`; another list's stays.
    fn clear(&self, owner: &Rc<()>) {
        let mut inner = self.0.borrow_mut();
        if inner.owner.ptr_eq(&Rc::downgrade(owner)) {
            inner.marked = None;
        }
    }
}

#[cfg(test)]
mod tests;
