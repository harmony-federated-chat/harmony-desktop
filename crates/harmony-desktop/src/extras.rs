// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Extra chats beside the main one: which conversation each lane shows and what is typed in its
//! composer. Where the lanes sit, fold and resize is [`crate::lanes`] (`Lane::Extra(id)`); the
//! messages are handled in `app::extras`, the widgets are in [`crate::view_extras`].

use iced::widget::text_editor;

use crate::backend::{Attachment, ChannelId, MessageId};
use crate::state::Nav;

type Res<T> = Result<T, crate::backend::BackendError>;

/// What is typed in one extra lane's composer (each lane has its own).
#[derive(Debug, Default)]
pub struct ExtraUi {
    pub draft: text_editor::Content,
    pub reply_to: Option<MessageId>,
    /// The message being edited in the composer.
    pub editing: Option<MessageId>,
    /// The `@name` or `/command` suggestions of the composer.
    pub mention: Option<crate::app::MentionPopup>,
    pub attachments: Vec<Attachment>,
    /// Files still being read.
    pub uploading: usize,
}

/// One extra chat lane.
#[derive(Debug)]
pub struct ExtraChat {
    pub id: u32,
    /// A channel or a DM, never `Home`.
    pub nav: Nav,
    pub ui: ExtraUi,
}

impl ExtraChat {
    pub fn channel(&self) -> Option<&ChannelId> {
        match &self.nav {
            Nav::Channel(_, c) | Nav::Dm(c) => Some(c),
            Nav::Home => None,
        }
    }
}

/// The extra chat lanes in the order they were opened, and the open channel switcher.
#[derive(Debug, Default)]
pub struct Extras {
    pub list: Vec<ExtraChat>,
    next_id: u32,
    /// The lane whose channel switcher is open.
    pub menu: Option<u32>,
    /// The lane whose composer was used last (the target of formatting shortcuts).
    pub focus: Option<u32>,
    /// The lane the pointer is over: a dropped file belongs to it.
    pub hover: Option<u32>,
    /// The lane to flash because a click jumped to it, and until when (ms).
    pub flash: Option<(u32, crate::backend::Millis)>,
    /// Communities already asked for while restoring (once each).
    pub asked: std::collections::HashSet<crate::backend::CommunityId>,
}

impl Extras {
    pub fn get(&self, id: u32) -> Option<&ExtraChat> {
        self.list.iter().find(|x| x.id == id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut ExtraChat> {
        self.list.iter_mut().find(|x| x.id == id)
    }

    /// The lane showing the conversation, if any.
    pub fn find(&self, nav: &Nav) -> Option<u32> {
        self.list.iter().find(|x| &x.nav == nav).map(|x| x.id)
    }

    /// Adds a lane with a new id, or `id` when it is a restored one.
    pub fn add(&mut self, nav: Nav, id: Option<u32>) -> u32 {
        let id = id.unwrap_or(self.next_id);
        self.next_id = self.next_id.max(id + 1);
        self.list.push(ExtraChat {
            id,
            nav,
            ui: ExtraUi::default(),
        });
        id
    }

    pub fn remove(&mut self, id: u32) {
        self.list.retain(|x| x.id != id);
        if self.menu == Some(id) {
            self.menu = None;
        }
        if self.hover == Some(id) {
            self.hover = None;
        }
    }
}

/// The scroll id of an extra lane's timeline.
pub fn timeline_id(id: u32) -> iced::widget::Id {
    iced::widget::Id::from(format!("extra-timeline-{id}"))
}

/// The id of an extra lane as a whole, to find the one under dragged files.
pub fn lane_id(id: u32) -> iced::widget::Id {
    iced::widget::Id::from(format!("extra-lane-{id}"))
}

/// The id of an extra lane's editor.
pub fn composer_id(id: u32) -> iced::widget::Id {
    iced::widget::Id::from(format!("extra-composer-{id}"))
}

#[derive(Debug, Clone)]
pub enum ExtraMsg {
    /// An edit or cursor move in the lane's composer.
    Compose(u32, text_editor::Action),
    /// A formatting shortcut: for the lane typed in last.
    FormatFocused(crate::compose_keys::Fmt),
    /// A row of the suggestions of the lane typed in last.
    MentionPickFocused(usize),
    MentionStepFocused(isize),
    /// Edit one of my messages of the lane in its composer.
    Edit(u32, MessageId),
    /// The pointer entered or left the lane.
    Hover(u32, bool),
    Send(u32),
    /// Reply to a message of the lane.
    Reply(u32, MessageId),
    /// Escape in the composer: the reply, else the switcher.
    Cancel(u32),
    /// Arrow up in the lane's empty message field.
    EditLast(u32),
    /// The channel switcher: show or hide it.
    Menu(u32),
    /// Show another channel of the same community in the lane.
    Switch(u32, ChannelId),
    /// Swap the lane with the main chat.
    MakeMain(u32),
    Pick(u32),
    Picked(Nav, Result<crate::picker::Picked, crate::picker::PickError>),
    Uploaded(Nav, Res<Attachment>),
    /// The first message of a draft lane went out: the lane shows the real conversation.
    FirstSent(u32, Res<crate::backend::DmChannel>),
    RemoveFile(u32, usize),
    /// The lane's timeline scrolled: near the top, load older messages.
    Scrolled(u32, iced::widget::scrollable::Viewport),
}
