// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What the buttons over a message offer, in the web app's order and words: the usual ones as
//! icons, copying, deleting and reporting with their words in the "more" menu.

use iced::Point;

use crate::app::App;
use crate::backend::{ChannelId, MessageId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Reply,
    StartThread,
    Pin,
    Unpin,
    Edit,
    CopySelection,
    Copy,
    Delete,
    Report,
}

/// What holds for one message and the account looking at it.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Caps {
    pub own: bool,
    pub sent: bool,
    pub in_thread: bool,
    pub can_start_thread: bool,
    pub can_pin: bool,
    pub pinned: bool,
    pub can_delete_others: bool,
    pub has_text: bool,
}

/// The "more" menu that is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub channel: ChannelId,
    pub message: MessageId,
    /// The extra lane the message is in.
    pub extra: Option<u32>,
    pub at: Point,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Reply => "Reply",
            Self::StartThread => "Start thread",
            Self::Pin => "Pin message",
            Self::Unpin => "Unpin message",
            Self::Edit => "Edit message",
            Self::CopySelection => "Copy selection",
            Self::Copy => "Copy text",
            Self::Delete => "Delete message",
            Self::Report => "Report message",
        }
    }

    /// Rare and dangerous ones keep their words, in the "more" menu.
    pub fn in_menu(self) -> bool {
        matches!(self, Self::Copy | Self::CopySelection) || self.dangerous()
    }

    pub fn dangerous(self) -> bool {
        matches!(self, Self::Delete | Self::Report)
    }
}

impl App {
    /// Whether a message is drawn as pointed at: under the pointer, or the one of the open "more"
    /// menu (whose layer takes the pointer away from the chat).
    pub(crate) fn message_marked(&self, id: &MessageId, extra: Option<u32>) -> bool {
        self.hovered.as_ref() == Some(id)
            || self
                .message_menu
                .as_ref()
                .is_some_and(|o| o.message == *id && o.extra == extra)
    }

    /// Closes the "more" menu when its message is gone, or when something else took the screen.
    pub(crate) fn sync_message_menu(&mut self) {
        let Some(open) = &self.message_menu else {
            return;
        };
        let there = self.chat.as_ref().is_some_and(|c| {
            c.threads.message(&open.message).is_some()
                || c.timeline(&open.channel)
                    .is_some_and(|t| t.get(&open.message).is_some())
        });
        if !there || self.dialog.is_some() || self.settings.is_some() || self.moderation.is_some() {
            self.message_menu = None;
        }
    }
}

pub fn actions(c: Caps) -> Vec<Action> {
    let mut list = Vec::new();
    // Replying and pinning are for the channel's own messages, not for those inside a thread.
    if !c.in_thread {
        list.push(Action::Reply);
    }
    if c.can_start_thread {
        list.push(Action::StartThread);
    }
    if !c.in_thread && c.sent && c.can_pin {
        list.push(if c.pinned { Action::Unpin } else { Action::Pin });
    }
    if c.own {
        list.push(Action::Edit);
    }
    if c.has_text {
        list.push(Action::Copy);
    }
    if c.own {
        list.push(Action::Delete);
    } else if c.sent {
        if c.can_delete_others {
            list.push(Action::Delete);
        }
        list.push(Action::Report);
    }
    list
}

/// The entries of the "more" menu; `marked` is whether text in the history is marked.
pub fn menu(c: Caps, marked: bool) -> Vec<Action> {
    let own = actions(c).into_iter().filter(|a| a.in_menu());
    marked
        .then_some(Action::CopySelection)
        .into_iter()
        .chain(own)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Dialog, Msg};
    use crate::backend::{Delivery, Event, Message, MessagePage, UserId};
    use crate::extras::ExtraMsg;
    use crate::usermenu::UserMenuMsg;
    use crate::view::timeline::action_msg;

    fn labels(c: Caps, menu: bool) -> Vec<&'static str> {
        actions(c)
            .into_iter()
            .filter(|a| a.in_menu() == menu)
            .map(Action::label)
            .collect()
    }

    fn sent() -> Caps {
        Caps {
            sent: true,
            ..Caps::default()
        }
    }

    #[test]
    fn an_own_message_has_reply_thread_pin_and_edit_as_icons_and_delete_in_the_menu() {
        let c = Caps {
            own: true,
            can_start_thread: true,
            can_pin: true,
            ..sent()
        };
        assert_eq!(
            labels(c, false),
            ["Reply", "Start thread", "Pin message", "Edit message"]
        );
        assert_eq!(labels(c, true), ["Delete message"]);
    }

    #[test]
    fn another_persons_message_can_be_reported_and_deleted_only_with_the_permission() {
        assert_eq!(labels(sent(), false), ["Reply"]);
        assert_eq!(labels(sent(), true), ["Report message"]);
        let c = Caps {
            can_delete_others: true,
            ..sent()
        };
        assert_eq!(labels(c, true), ["Delete message", "Report message"]);
    }

    #[test]
    fn what_was_not_sent_offers_no_pinning_and_nothing_about_others() {
        let c = Caps {
            can_pin: true,
            can_delete_others: true,
            ..Caps::default()
        };
        assert_eq!(actions(c), [Action::Reply]);
        let own = Caps { own: true, ..c };
        assert_eq!(actions(own), [Action::Reply, Action::Edit, Action::Delete]);
    }

    #[test]
    fn inside_a_thread_there_is_no_reply_or_pin() {
        let c = Caps {
            in_thread: true,
            can_pin: true,
            own: true,
            ..sent()
        };
        assert_eq!(actions(c), [Action::Edit, Action::Delete]);
    }

    #[test]
    fn a_pinned_message_offers_unpinning() {
        let c = Caps {
            can_pin: true,
            pinned: true,
            ..sent()
        };
        assert!(actions(c).contains(&Action::Unpin));
        assert_eq!(Action::Unpin.label(), "Unpin message");
    }

    #[test]
    fn a_message_with_text_offers_copying_it_first_in_the_menu() {
        let c = Caps {
            has_text: true,
            ..sent()
        };
        assert_eq!(labels(c, true), ["Copy text", "Report message"]);
        let own = Caps { own: true, ..c };
        assert_eq!(labels(own, true), ["Copy text", "Delete message"]);
        assert!(!labels(sent(), true).contains(&"Copy text"), "a picture");
    }

    #[test]
    fn marked_text_is_offered_first_in_the_menu() {
        let c = Caps {
            has_text: true,
            ..sent()
        };
        assert_eq!(menu(c, true)[..2], [Action::CopySelection, Action::Copy]);
        assert_eq!(Action::CopySelection.label(), "Copy selection");
        assert!(!menu(c, false).contains(&Action::CopySelection));
    }

    #[test]
    fn copying_takes_the_text_as_it_is_written_with_the_names_of_the_mentioned() {
        let (mut app, own, mut other) = chat_app();
        let chat = app.chat.as_ref().unwrap();
        assert!(matches!(
            action_msg(chat, &own, None, Action::Copy),
            Msg::CopyText(t) if t == "hi"
        ));
        other.content = "two\n**lines**".into();
        let copy = action_msg(chat, &other, None, Action::Copy);
        assert!(matches!(&copy, Msg::CopyText(t) if t == "two\n**lines**"));
        let _ = app.update(open(&other));
        let _ = app.update(Msg::MessagePick(Box::new(copy)));
        assert!(app.message_menu.is_none());
        assert_eq!(app.copied.as_deref(), Some("two\n**lines**"));
    }

    /// The mock app with a channel holding one own and one other's message.
    fn chat_app() -> (crate::app::App, Message, Message) {
        let (mut app, _) = crate::wayout::app_tests::app();
        let chat = app.chat.as_mut().unwrap();
        let channel = ChannelId::new("c");
        let me = chat.me.id.clone();
        let message = |id: &str, author| Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id: MessageId::new(id),
            channel: channel.clone(),
            author,
            content: "hi".into(),
            timestamp: 1,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            delivery: Delivery::Sent,
            device: None,
            sticker: None,
            thread: None,
            webhook: None,
            command: None,
        };
        let own = message("own", me);
        let other = message("other", UserId::new("u-ada"));
        let messages = vec![own.clone(), other.clone()];
        chat.on_page(
            &channel,
            MessagePage {
                messages,
                has_more: false,
            },
            false,
        );
        assert!(chat.timeline(&channel).unwrap().get(&other.id).is_some());
        (app, own, other)
    }

    fn open(m: &Message) -> Msg {
        Msg::MessageMenu(Some((m.channel.clone(), m.id.clone(), None)))
    }

    #[test]
    fn the_more_menu_closes_on_escape_and_when_an_entry_is_picked() {
        let (mut app, _, m) = chat_app();
        let _ = app.update(open(&m));
        assert!(app.message_menu.is_some());
        let _ = app.update(Msg::Escape);
        assert!(app.message_menu.is_none());
        let _ = app.update(open(&m));
        let _ = app.update(Msg::MessagePick(Box::new(Msg::OpenDialog(
            Dialog::DmRequests,
        ))));
        assert!(app.message_menu.is_none());
        assert!(matches!(app.dialog, Some(Dialog::DmRequests)));
    }

    #[test]
    fn the_message_of_the_open_menu_stays_marked_without_the_pointer() {
        let (mut app, own, m) = chat_app();
        assert!(!app.message_marked(&m.id, None));
        let _ = app.update(open(&m));
        let _ = app.update(Msg::Unhover(m.id.clone()));
        assert!(app.message_marked(&m.id, None));
        assert!(!app.message_marked(&own.id, None));
        assert!(!app.message_marked(&m.id, Some(1)), "only in its own lane");
        let _ = app.update(Msg::Escape);
        assert!(!app.message_marked(&m.id, None));
    }

    #[test]
    fn the_menu_goes_with_its_message_and_under_a_dialog() {
        let (mut app, _, m) = chat_app();
        let _ = app.update(open(&m));
        let _ = app.update(Msg::OpenDialog(Dialog::DmRequests));
        assert!(app.message_menu.is_none());
        app.dialog = None;
        let _ = app.update(open(&m));
        let chat = app.chat.as_mut().unwrap();
        chat.on_event(
            Event::MessageDeleted {
                channel: m.channel.clone(),
                id: m.id.clone(),
            },
            0,
        );
        let _ = app.update(Msg::Unhover(m.id.clone()));
        assert!(app.message_menu.is_none());
    }

    #[test]
    fn each_entry_does_what_it_says_for_own_and_others_and_in_the_chat_it_is_in() {
        let (app, own, other) = chat_app();
        let chat = app.chat.as_ref().unwrap();
        let msg = |m, extra, a| action_msg(chat, m, extra, a);
        assert!(matches!(msg(&own, None, Action::Delete), Msg::Delete(id) if id == own.id));
        assert!(matches!(
            msg(&other, None, Action::Delete),
            Msg::UserMenu(UserMenuMsg::DeleteMessage(_, id)) if id == other.id
        ));
        assert!(matches!(msg(&other, None, Action::Reply), Msg::Reply(_)));
        assert!(matches!(
            msg(&other, Some(7), Action::Reply),
            Msg::Extra(ExtraMsg::Reply(7, id)) if id == other.id
        ));
        assert!(matches!(msg(&own, None, Action::Edit), Msg::Edit(_)));
        assert!(matches!(
            msg(&own, Some(7), Action::Edit),
            Msg::Extra(ExtraMsg::Edit(7, id)) if id == own.id
        ));
    }
}
