// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! A letter typed outside a text field starts writing in the open chat (web `logic/writing.ts`,
//! `startsTyping`).

use iced::keyboard::Modifiers;
use iced::widget::{operation, text_editor};

use super::*;
use crate::extras::ExtraMsg;
use crate::threads::ThreadMsg;

/// What a key press writes, when it is one that a message starts with. Space is none: it
/// scrolls and presses buttons.
pub(super) fn starts(text: Option<&str>, modifiers: Modifiers) -> Option<String> {
    let text = text?;
    let plain = !modifiers.control() && !modifiers.alt() && !modifiers.logo();
    let writes = !text.trim().is_empty() && !text.chars().any(char::is_control);
    (plain && writes).then(|| text.to_owned())
}

impl App {
    /// Whether something lies over the chat or in place of it, which the keys are then for.
    fn chat_covered(&self) -> bool {
        let Some(chat) = &self.chat else {
            return true;
        };
        !matches!(self.screen, Screen::Main)
            || self.dialog.is_some()
            || self.settings.is_some()
            || self.moderation.is_some()
            || self.voice.fullscreen
            || self.voice.menu.is_some()
            || self.voice.devices_open
            || self.community_menu.is_some()
            || self.conv_menu.is_some()
            || self.message_menu.is_some()
            || self.rail_menu.is_some()
            || self.emoji_picker.is_some()
            || self.lane_menu
            || self.extras.menu.is_some()
            || self.readers.open.is_some()
            || chat.channel_menu.is_some()
    }

    /// The pane that was pressed last is the one to write in: a lane, the thread or the main chat.
    pub(super) fn pressed_pane(&mut self) {
        self.write_in = self.drop_target().and_then(|t| self.place(t));
    }

    /// The pane to write in; the main chat when the one pressed last is closed.
    fn writing_pane(&self) -> DropTarget {
        self.write_in
            .as_ref()
            .and_then(|place| self.target_of(place))
            .unwrap_or(DropTarget::Main)
    }

    /// Gives the message field of the pane in use the focus and the letter; nothing where there
    /// is no such field.
    pub(super) fn typed_outside(&mut self, text: String) -> Task<Msg> {
        if self.chat_covered() {
            return Task::none();
        }
        let target = self.writing_pane();
        let field: iced::widget::Id = match target {
            DropTarget::Lane(id) => crate::extras::composer_id(id),
            DropTarget::Thread => "thread-composer".into(),
            DropTarget::Main | DropTarget::Picture => "composer".into(),
        };
        operation::focus::<Msg>(field.clone()).chain(operation::is_focused(field).then(
            move |there| {
                if !there {
                    return Task::none();
                }
                let paste = text_editor::Edit::Paste(Arc::new(text.clone()));
                let action = text_editor::Action::Edit(paste);
                Task::done(match target {
                    DropTarget::Lane(id) => Msg::Extra(ExtraMsg::Compose(id, action)),
                    DropTarget::Thread => ThreadMsg::Compose(action).into(),
                    DropTarget::Main | DropTarget::Picture => Msg::Composer(action),
                })
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_start_a_message_and_shortcuts_do_not() {
        let none = Modifiers::empty();
        for typed in ["a", "Å", "?", "1", "ж"] {
            assert_eq!(starts(Some(typed), none).as_deref(), Some(typed));
        }
        assert_eq!(starts(Some("A"), Modifiers::SHIFT).as_deref(), Some("A"));
        for other in [" ", "\r", "\t", "\u{8}", "\u{1b}", "\u{7f}", ""] {
            assert_eq!(starts(Some(other), none), None, "{other:?}");
        }
        assert_eq!(starts(None, none), None);
        for held in [Modifiers::CTRL, Modifiers::ALT, Modifiers::LOGO] {
            assert_eq!(starts(Some("c"), held), None);
        }
    }

    #[test]
    fn what_lies_over_the_chat_keeps_the_keys() {
        let mut app = super::extras::tests::app();
        let types = |app: &mut App| app.update(Msg::TypedOutside("h".into())).units() > 0;
        app.screen = Screen::Main;
        assert!(types(&mut app));
        app.lane_menu = true;
        assert!(!types(&mut app));
        app.lane_menu = false;
        app.dialog = Some(Dialog::DmRequests);
        assert!(!types(&mut app));
        app.dialog = None;
        app.chat = None;
        assert!(!types(&mut app));
    }

    #[test]
    fn the_pane_pressed_last_gets_the_letter() {
        let mut app = super::extras::tests::app();
        app.screen = Screen::Main;
        assert_eq!(app.writing_pane(), DropTarget::Main);
        let _ = app.update(Msg::OpenBeside(super::extras::tests::nav("b")));
        let id = app.lanes.extras()[0].0;
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(id, true)));
        // Only a press counts, not the pointer passing over.
        assert_eq!(app.writing_pane(), DropTarget::Main);
        let _ = app.update(Msg::PressedPane);
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(id, false)));
        assert_eq!(app.writing_pane(), DropTarget::Lane(id));
        let _ = app.update(Msg::Lane(LaneMsg::Close(crate::lanes::Lane::Extra(id))));
        assert_eq!(app.writing_pane(), DropTarget::Main);
    }
}
