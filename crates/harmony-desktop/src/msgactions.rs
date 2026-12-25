// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What the buttons over a message offer, in the web app's order and words: the usual ones as
//! icons, deleting and reporting with their words in the "more" menu.

use iced::Point;

use crate::backend::{ChannelId, MessageId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Reply,
    StartThread,
    Pin,
    Unpin,
    Edit,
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
            Self::Delete => "Delete message",
            Self::Report => "Report message",
        }
    }

    /// Rare and dangerous ones keep their words, in the "more" menu.
    pub fn in_menu(self) -> bool {
        matches!(self, Self::Delete | Self::Report)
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
        list.push(if c.pinned {
            Action::Unpin
        } else {
            Action::Pin
        });
    }
    if c.own {
        list.extend([Action::Edit, Action::Delete]);
    } else if c.sent {
        if c.can_delete_others {
            list.push(Action::Delete);
        }
        list.push(Action::Report);
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Dialog, Msg};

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
    fn the_more_menu_closes_on_escape_and_when_an_entry_is_picked() {
        let (mut app, _) = crate::wayout::app_tests::app();
        let open = || {
            Msg::MessageMenu(Some((ChannelId::new("c"), MessageId::new("m"), None)))
        };
        let _ = app.update(open());
        assert!(app.message_menu.is_some());
        let _ = app.update(Msg::Escape);
        assert!(app.message_menu.is_none());
        let _ = app.update(open());
        let _ = app.update(Msg::MessagePick(Box::new(Msg::OpenDialog(Dialog::DmRequests))));
        assert!(app.message_menu.is_none());
        assert!(matches!(app.dialog, Some(Dialog::DmRequests)));
    }
}
