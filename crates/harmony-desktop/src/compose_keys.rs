// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The composer's formatting shortcuts (Ctrl+B, Ctrl+I, Ctrl+E). The markers stay in the text as
//! typed: there is no hidden formatting state (chat spec §2.9.6.7).

use std::sync::Arc;

use iced::widget::text_editor::{Action, Content, Edit, Motion};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fmt {
    Bold,
    Italic,
    Code,
}

impl Fmt {
    fn marker(self) -> &'static str {
        match self {
            Fmt::Bold => "**",
            Fmt::Italic => "*",
            Fmt::Code => "`",
        }
    }

    /// The format of a shortcut key (`b`, `i`, `e`), used with the command modifier.
    pub fn from_key(key: &str) -> Option<Self> {
        match key.to_lowercase().as_str() {
            "b" => Some(Fmt::Bold),
            "i" => Some(Fmt::Italic),
            "e" => Some(Fmt::Code),
            _ => None,
        }
    }
}

/// Wraps the selection in the markers of `fmt` and keeps it selected, or, with nothing selected,
/// inserts a pair of markers and puts the cursor between them. A selection that spans lines and
/// is made code gets a fenced block.
pub fn apply(content: &mut Content, fmt: Fmt) {
    let marker = fmt.marker();
    let selected = content.selection().filter(|s| !s.is_empty());
    let (open, close) = match &selected {
        Some(s) if fmt == Fmt::Code && s.contains('\n') => ("```\n", "\n```"),
        _ => (marker, marker),
    };
    let inner = selected.clone().unwrap_or_default();
    content.perform(Action::Edit(Edit::Paste(Arc::new(format!(
        "{open}{inner}{close}"
    )))));
    for _ in 0..close.chars().count() {
        content.perform(Action::Move(Motion::Left));
    }
    for _ in 0..inner.chars().count() {
        content.perform(Action::Select(Motion::Left));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(content: &mut Content, from_start: usize, len: usize) {
        content.perform(Action::Move(Motion::DocumentStart));
        for _ in 0..from_start {
            content.perform(Action::Move(Motion::Right));
        }
        for _ in 0..len {
            content.perform(Action::Select(Motion::Right));
        }
    }

    fn text(content: &Content) -> String {
        content.text().trim_end_matches('\n').to_owned()
    }

    #[test]
    fn a_selection_is_wrapped_and_stays_selected() {
        let mut c = Content::with_text("hello world");
        select(&mut c, 6, 5);
        apply(&mut c, Fmt::Bold);
        assert_eq!(text(&c), "hello **world**");
        assert_eq!(c.selection().as_deref(), Some("world"));
        // Typing now replaces the word, inside the markers.
        c.perform(Action::Edit(Edit::Insert('x')));
        assert_eq!(text(&c), "hello **x**");
    }

    #[test]
    fn without_a_selection_the_markers_come_in_pairs_around_the_cursor() {
        let mut c = Content::with_text("a ");
        c.perform(Action::Move(Motion::DocumentEnd));
        apply(&mut c, Fmt::Italic);
        assert_eq!(text(&c), "a **");
        c.perform(Action::Edit(Edit::Insert('i')));
        assert_eq!(text(&c), "a *i*");
        let mut c = Content::new();
        apply(&mut c, Fmt::Code);
        assert_eq!(text(&c), "``");
        c.perform(Action::Edit(Edit::Insert('x')));
        assert_eq!(text(&c), "`x`");
    }

    #[test]
    fn code_over_several_lines_is_a_fenced_block() {
        let mut c = Content::with_text("a\nb");
        select(&mut c, 0, 3);
        apply(&mut c, Fmt::Code);
        assert_eq!(text(&c), "```\na\nb\n```");
        assert_eq!(c.selection().as_deref(), Some("a\nb"));
    }

    #[test]
    fn the_shortcut_keys() {
        assert_eq!(Fmt::from_key("b"), Some(Fmt::Bold));
        assert_eq!(Fmt::from_key("I"), Some(Fmt::Italic));
        assert_eq!(Fmt::from_key("e"), Some(Fmt::Code));
        assert_eq!(Fmt::from_key("x"), None);
    }
}
