// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The composer's formatting shortcuts (Ctrl+B, Ctrl+I, Ctrl+E). The markers stay in the text as
//! typed: there is no hidden formatting state (chat spec §2.9.6.7).

use std::sync::Arc;

use iced::widget::text_editor::{Action, Binding, Content, Edit, KeyPress, Motion};

use crate::app::{MentionPopup, Msg};
use crate::backend::{Delivery, Message, UserId};
use crate::expressions::Pick;
use crate::state::Chat;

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

/// The messages a composer's keys send; the channel and the thread composer each have their own.
pub struct Keys {
    pub submit: Msg,
    pub pick: fn(usize) -> Msg,
    /// Moves the selected suggestion by this many rows (the arrow keys).
    pub step: fn(isize) -> Msg,
    pub format: fn(Fmt) -> Msg,
    pub cancel: Msg,
    /// Ctrl+V: files and pictures are attached, text goes in.
    pub paste: Msg,
    /// Arrow up in an empty field: edit one's own last message of the conversation.
    pub edit_last: Msg,
    /// The composer holds no text.
    pub empty: bool,
    /// The selected suggestion cannot be used: Enter sends what is typed.
    pub blocked: bool,
    /// Text is selected in the composer: Ctrl+Backspace / Ctrl+Delete delete just that.
    pub selected: bool,
}

/// The key bindings of a composer: Enter sends and Shift+Enter breaks the line; with mention
/// suggestions open (`popup` is the selected row) Enter and Tab pick one.
pub fn binding(kp: KeyPress, popup: Option<usize>, keys: &Keys) -> Option<Binding<Msg>> {
    use iced::keyboard::{Key, key::Named};
    // iced asks every text editor in the window, focused or not. Only the focused one may act:
    // otherwise the first composer in the window takes Enter and sends its own draft.
    if !matches!(kp.status, iced::widget::text_editor::Status::Focused { .. }) {
        return None;
    }
    match kp.key.as_ref() {
        Key::Named(Named::Enter | Named::Tab) if popup.is_some() && !keys.blocked => {
            Some(Binding::Custom((keys.pick)(popup.unwrap_or(0))))
        }
        Key::Named(Named::ArrowUp) if popup.is_some() => Some(Binding::Custom((keys.step)(-1))),
        Key::Named(Named::ArrowDown) if popup.is_some() => Some(Binding::Custom((keys.step)(1))),
        Key::Named(Named::ArrowUp) if keys.empty && kp.modifiers.is_empty() => {
            Some(Binding::Custom(keys.edit_last.clone()))
        }
        Key::Character(c) if kp.modifiers.command() => match Fmt::from_key(c) {
            Some(f) => Some(Binding::Custom((keys.format)(f))),
            None => match Binding::from_key_press(kp) {
                Some(Binding::Paste) => Some(Binding::Custom(keys.paste.clone())),
                other => other,
            },
        },
        // Ctrl+Backspace / Ctrl+Delete (Option on macOS) remove the word before / after the
        // cursor; iced only deletes one character.
        Key::Named(Named::Backspace) if kp.modifiers.jump() && keys.selected => {
            Some(Binding::Backspace)
        }
        Key::Named(Named::Delete) if kp.modifiers.jump() && keys.selected => Some(Binding::Delete),
        Key::Named(Named::Backspace) if kp.modifiers.jump() => Some(Binding::Sequence(vec![
            Binding::Select(Motion::WordLeft),
            Binding::Backspace,
        ])),
        Key::Named(Named::Delete) if kp.modifiers.jump() => Some(Binding::Sequence(vec![
            Binding::Select(Motion::WordRight),
            Binding::Delete,
        ])),
        Key::Named(Named::Enter) if kp.modifiers.shift() => Some(Binding::Enter),
        Key::Named(Named::Enter) => Some(Binding::Custom(keys.submit.clone())),
        Key::Named(Named::Escape) => Some(Binding::Custom(keys.cancel.clone())),
        _ => Binding::from_key_press(kp),
    }
}

/// Whether the composer holds no text at all.
pub fn is_empty(content: &Content) -> bool {
    content.line_count() <= 1 && content.line(0).is_none_or(|l| l.text.is_empty())
}

/// The message arrow up edits: one's own last one, if it may be edited (not an older one
/// instead).
pub fn last_own_to_edit<'a>(messages: &'a [Message], me: &UserId) -> Option<&'a Message> {
    let last = messages.iter().rfind(|m| &m.author == me)?;
    let sent = matches!(last.delivery, Delivery::Sent | Delivery::Unverified);
    (sent && last.webhook.is_none() && last.sticker.is_none()).then_some(last)
}

impl MentionPopup {
    /// The row Enter and Tab pick.
    pub fn picks_selected(&self) -> Option<usize> {
        (!(self.emoji.get(self.selected)).is_some_and(Pick::blocked)).then_some(self.selected)
    }
}

/// The suggestions for the `@name` or `/command` before the cursor of a composer.
pub fn mention_popup(chat: &Chat, content: &Content) -> Option<MentionPopup> {
    mention_popup_in(chat, &chat.nav, content)
}

/// As [`mention_popup`], for the conversation `nav` (an extra lane's).
pub fn mention_popup_in(
    chat: &Chat,
    nav: &crate::state::Nav,
    content: &Content,
) -> Option<MentionPopup> {
    let pos = content.cursor().position;
    let line = content.line(pos.line)?;
    let before = line.text.get(..pos.column.min(line.text.len()))?;
    if pos.line == 0
        && let Some(query) = crate::integrations::command_query(before)
    {
        let commands = chat.command_candidates_in(nav, query);
        if !commands.is_empty() {
            return Some(MentionPopup {
                query: query.to_owned(),
                candidates: Vec::new(),
                commands,
                emoji: Vec::new(),
                selected: 0,
            });
        }
    }
    if let Some(query) = crate::richtext::emoji_query(before) {
        let emoji = chat.emoji_candidates_in(nav, query);
        return (!emoji.is_empty()).then(|| MentionPopup {
            query: query.to_owned(),
            candidates: Vec::new(),
            commands: Vec::new(),
            emoji,
            selected: 0,
        });
    }
    let mention = crate::richtext::mention_query(before);
    // Whichever sign was typed last, if a channel matches (names may contain both).
    if let Some((at, query)) = crate::richtext::channel_query(before)
        && mention.is_none_or(|(m, _)| at > m)
    {
        let channels = chat.channel_mentionables(nav);
        let candidates: Vec<_> = crate::richtext::channel_suggestions(query, &channels, 8)
            .into_iter()
            .cloned()
            .collect();
        if !candidates.is_empty() {
            return Some(MentionPopup {
                query: query.to_owned(),
                candidates,
                commands: Vec::new(),
                emoji: Vec::new(),
                selected: 0,
            });
        }
    }
    let (_, query) = mention?;
    let candidates = chat.mention_candidates_in(nav, query);
    (!candidates.is_empty()).then(|| MentionPopup {
        query: query.to_owned(),
        candidates,
        commands: Vec::new(),
        emoji: Vec::new(),
        selected: 0,
    })
}

/// The text of `content` before the sign of what `pop` completes, and after the cursor.
pub fn around_completion(content: &Content, pop: &MentionPopup) -> (String, String) {
    let (mut text, cursor) = (content.text(), cursor_byte(content));
    let after = text.split_off(cursor.min(text.len()));
    text.truncate(text.len().saturating_sub(pop.query.len() + 1));
    (text, after)
}

/// Where the cursor of `content` is, in bytes of its text.
pub fn cursor_byte(content: &Content) -> usize {
    let at = content.cursor().position;
    (0..at.line)
        .filter_map(|i| content.line(i))
        .map(|l| l.text.len() + 1)
        .sum::<usize>()
        + at.column
}

/// Moves the selected row of `pop` by `delta`, wrapping around.
pub fn step_selection(pop: &mut MentionPopup, delta: isize) {
    let n = pop
        .emoji
        .len()
        .max(pop.commands.len())
        .max(pop.candidates.len());
    if n > 0 {
        pop.selected = (pop.selected as isize + delta).rem_euclid(n as isize) as usize;
    }
}

/// Replaces the typed `@query` (or `/query`, `:query`) with suggestion `i`. False if there is none.
pub fn complete_mention(content: &mut Content, pop: &MentionPopup, i: usize) -> bool {
    let picked = if !pop.emoji.is_empty() {
        pop.emoji.get(i).map(crate::expressions::Pick::text)
    } else if pop.commands.is_empty() {
        pop.candidates.get(i).map(|c| {
            let sign = match c.kind {
                crate::richtext::MentionKind::Channel(_) => '#',
                _ => '@',
            };
            format!("{sign}{} ", c.name)
        })
    } else {
        pop.commands.get(i).map(|c| format!("/{} ", c.name))
    };
    let Some(picked) = picked else {
        return false;
    };
    for _ in 0..=pop.query.chars().count() {
        content.perform(Action::Select(Motion::Left));
    }
    content.perform(Action::Edit(Edit::Paste(Arc::new(picked))));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the editing part of a binding on `content`, as the text editor does.
    fn run(content: &mut Content, b: Binding<Msg>) {
        match b {
            Binding::Sequence(all) => all.into_iter().for_each(|b| run(content, b)),
            Binding::Select(m) => content.perform(Action::Select(m)),
            Binding::Backspace => content.perform(Action::Edit(Edit::Backspace)),
            Binding::Delete => content.perform(Action::Edit(Edit::Delete)),
            other => panic!("unexpected binding {other:?}"),
        }
    }

    fn word_key(named: iced::keyboard::key::Named) -> KeyPress {
        use iced::keyboard::{Key, Modifiers, key::NativeCode, key::Physical};
        KeyPress {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: Physical::Unidentified(NativeCode::Unidentified),
            // The "jump" modifier: Ctrl, or Option on macOS.
            modifiers: if cfg!(target_os = "macos") {
                Modifiers::ALT
            } else {
                Modifiers::CTRL
            },
            text: None,
            status: iced::widget::text_editor::Status::Focused { is_hovered: false },
        }
    }

    fn keys() -> Keys {
        Keys {
            submit: Msg::Submit,
            pick: Msg::MentionPick,
            step: Msg::MentionStep,
            format: |_| Msg::Submit,
            cancel: Msg::Escape,
            paste: Msg::AttachPick,
            edit_last: Msg::EditLast,
            empty: false,
            selected: false,
            blocked: false,
        }
    }

    #[test]
    fn ctrl_v_asks_the_app_and_other_shortcuts_stay_with_the_editor() {
        use iced::keyboard::{Key, Modifiers, key::Named};
        let press = |c: &str, focused: bool| {
            let mut kp = KeyPress {
                key: Key::Character(c.into()),
                modified_key: Key::Character(c.into()),
                modifiers: Modifiers::COMMAND,
                ..word_key(Named::Enter)
            };
            if !focused {
                kp.status = iced::widget::text_editor::Status::Active;
            }
            binding(kp, None, &keys())
        };
        assert!(matches!(
            press("v", true),
            Some(Binding::Custom(Msg::AttachPick))
        ));
        assert!(press("v", false).is_none(), "another box has the focus");
        assert!(matches!(press("c", true), Some(Binding::Copy)));
    }

    #[test]
    fn arrows_step_the_suggestions_and_enter_picks_the_selected_one() {
        use iced::keyboard::key::Named;
        let key = |named| KeyPress {
            modifiers: iced::keyboard::Modifiers::empty(),
            ..word_key(named)
        };
        let step = |named, d: isize| {
            matches!(binding(key(named), Some(1), &keys()),
                Some(Binding::Custom(Msg::MentionStep(x))) if x == d)
        };
        assert!(step(Named::ArrowUp, -1) && step(Named::ArrowDown, 1));
        for named in [Named::Enter, Named::Tab] {
            assert!(matches!(
                binding(key(named), Some(2), &keys()),
                Some(Binding::Custom(Msg::MentionPick(2)))
            ));
        }
        let mut pop = MentionPopup {
            query: "sm".into(),
            candidates: vec![],
            commands: vec![],
            emoji: vec![crate::expressions::Pick::Unicode("a", "a"); 3],
            selected: 0,
        };
        step_selection(&mut pop, -1);
        assert_eq!(pop.selected, 2);
        step_selection(&mut pop, 1);
        assert_eq!(pop.selected, 0);
    }

    #[test]
    fn arrow_up_in_an_empty_field_edits_the_last_message_and_else_moves_the_cursor() {
        use iced::keyboard::key::Named;
        let up = || KeyPress {
            modifiers: iced::keyboard::Modifiers::empty(),
            ..word_key(Named::ArrowUp)
        };
        let empty = Keys {
            empty: true,
            ..keys()
        };
        assert!(matches!(
            binding(up(), None, &empty),
            Some(Binding::Custom(Msg::EditLast))
        ));
        assert!(!matches!(
            binding(up(), None, &keys()),
            Some(Binding::Custom(_))
        ));
        // With suggestions open the arrows step through them.
        assert!(matches!(
            binding(up(), Some(0), &empty),
            Some(Binding::Custom(Msg::MentionStep(-1)))
        ));
        assert!(is_empty(&Content::new()));
        assert!(!is_empty(&Content::with_text("a")));
        assert!(!is_empty(&Content::with_text("\n")));
    }

    #[test]
    fn ctrl_backspace_and_ctrl_delete_remove_a_whole_word() {
        use iced::keyboard::key::Named;
        let mut c = Content::with_text("hello big world");
        c.perform(Action::Move(Motion::DocumentEnd));
        run(
            &mut c,
            binding(word_key(Named::Backspace), None, &keys()).unwrap(),
        );
        assert_eq!(c.text().trim_end(), "hello big");
        c.perform(Action::Move(Motion::DocumentStart));
        run(
            &mut c,
            binding(word_key(Named::Delete), None, &keys()).unwrap(),
        );
        assert_eq!(c.text().trim_end(), " big");
    }

    #[test]
    fn with_a_selection_ctrl_backspace_deletes_only_the_selection() {
        use iced::keyboard::key::Named;
        for named in [Named::Backspace, Named::Delete] {
            let mut c = Content::with_text("hello big world");
            select(&mut c, 10, 3); // "wor"
            let keys = Keys {
                selected: true,
                ..keys()
            };
            run(&mut c, binding(word_key(named), None, &keys).unwrap());
            assert_eq!(c.text().trim_end(), "hello big ld", "{named:?}");
        }
    }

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
