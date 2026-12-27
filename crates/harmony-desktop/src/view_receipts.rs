// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Read receipts in the UI (harmony-chat §2.10.1): the avatars under a message, the list of
//! everyone who read up to it, and the sharing controls.

use iced::widget::{Column, Row, button, column, container, row, text, toggler, tooltip};
use iced::{Alignment, Length};

use crate::app::Msg;
use crate::backend::{ChannelId, Message, MessageId};
use crate::icons;
use crate::receipts::{self, Reader};
use crate::state::{Chat, Nav, format_ago};
use crate::theme;
use crate::view::{BOLD, El, SERIF, face_in, modal, muted};

const AVATAR: f32 = 16.0;

fn when(app: &crate::app::App, r: &Reader) -> String {
    r.at.map_or_else(
        || "read".to_owned(),
        |at| format!("read {}", format_ago(app.now, at)),
    )
}

/// The avatars of the people whose last-read message is `id`, drawn under it. Hover shows who
/// and when; a press opens the full list.
pub(crate) fn row_under<'a>(
    app: &'a crate::app::App,
    chat: &'a Chat,
    m: &Message,
    readers: &[Reader],
) -> El<'a> {
    let nav = chat.nav_of(&m.channel);
    let community = matches!(nav, Nav::Channel(..));
    let (shown, more) = receipts::split(readers, community);
    // The two ticks say what the pictures are: who has read this far.
    let mut faces = Row::new()
        .spacing(3)
        .align_y(Alignment::Center)
        .push(icons::icon(icons::CHECKS, 14.0, theme::t().text_muted));
    for r in shown {
        faces = faces.push(face_in(
            app,
            chat,
            &nav,
            &r.user,
            &chat.user_name_in(&nav, &r.user),
            AVATAR,
            None,
        ));
    }
    if more > 0 {
        faces = faces.push(muted(format!("+{more}")));
    }
    let mut tip = Column::new().spacing(2);
    for r in readers.iter().take(12) {
        tip = tip.push(
            text(format!(
                "{} {}",
                chat.user_name_in(&nav, &r.user),
                when(app, r)
            ))
            .size(12),
        );
    }
    if readers.len() > 12 {
        tip = tip.push(muted(format!("and {} more", readers.len() - 12)));
    }
    let chip = button(faces)
        .padding([2, 0])
        .on_press(Msg::ShowReaders(m.channel.clone(), m.id.clone()))
        .style(theme::flat(false, 8.0));
    tooltip(
        chip,
        container(tip).padding([4, 8]).style(theme::card),
        tooltip::Position::Top,
    )
    .gap(4)
    .into()
}

/// The dialog with everyone who read up to message `id`.
pub(crate) fn readers_dialog<'a>(
    app: &'a crate::app::App,
    chat: &'a Chat,
    channel: &ChannelId,
    id: &MessageId,
) -> El<'a> {
    let nav = chat.nav_of(channel);
    let readers = chat
        .readers_under(channel)
        .remove(id)
        .or_else(|| chat.thread_readers_under().remove(id))
        .unwrap_or_default();
    let mut list = Column::new().spacing(8);
    if readers.is_empty() {
        list = list.push(muted("Nobody stopped here any more."));
    }
    for r in &readers {
        let name = chat.user_name_in(&nav, &r.user);
        list = list.push(
            row![
                face_in(app, chat, &nav, &r.user, &name, 28.0, None),
                text(name).font(BOLD).width(Length::Fill),
                muted(when(app, r)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }
    modal(
        column![
            text("Read up to here").size(20).font(SERIF),
            muted("The last message each of them has read."),
            list,
            row![
                iced::widget::space::horizontal(),
                button(text("Close"))
                    .padding([8, 14])
                    .on_press(Msg::CloseDialog)
                    .style(theme::secondary),
            ],
        ]
        .spacing(14)
        .into(),
    )
}

/// The settings switch for sharing the user's own reading.
pub(crate) fn setting<'a>(chat: &Chat) -> El<'a> {
    column![
        text("Read receipts").font(BOLD),
        toggler(chat.receipts.send)
            .label("Let others see how far I have read")
            .on_toggle(Msg::SetReceipts),
        muted(
            "Turning this off only stops sharing your own position; you still see everyone else's.",
        ),
    ]
    .spacing(6)
    .into()
}

/// In the DM's menu: sharing in this conversation on or off, overriding the setting.
pub(crate) fn dm_item<'a>(chat: &Chat, channel: &ChannelId) -> El<'a> {
    let choice = chat.receipt_choice(channel);
    let on = chat.sends_receipts_in(channel);
    let label = format!(
        "Read receipts: {}{}",
        if on { "on" } else { "off" },
        if choice.is_some() { " (this chat)" } else { "" }
    );
    // Press: override the setting; press again: follow it.
    let next = if choice.is_some() { None } else { Some(!on) };
    iced::widget::tooltip(
        button(text(label).size(13))
            .padding([6, 10])
            .on_press(Msg::SetDmReceipts(channel.clone(), next))
            .style(theme::flat(false, 6.0)),
        container(text("Whether others in this chat see how far you have read").size(12))
            .padding([4, 8])
            .style(theme::card),
        iced::widget::tooltip::Position::Bottom,
    )
    .gap(4)
    .into()
}
