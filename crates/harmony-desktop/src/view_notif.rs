// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The notification settings dialog of a community or channel (harmony-chat §2.21.3).

use iced::widget::{Column, button, column, row, text};
use iced::{Alignment, Length};

use crate::app::{App, Msg};
use crate::backend::ChannelId;
use crate::notif::{Choice, Level, MUTES, Scope, Setting, mute_note};
use crate::state::Chat;
use crate::theme;
use crate::view::{BOLD, El, SERIF, modal, muted};

/// The name the dialog is about.
fn title(chat: &Chat, scope: Scope, id: &str) -> String {
    match scope {
        Scope::Community => chat
            .communities
            .iter()
            .find(|c| c.id.0 == id)
            .map_or_else(|| "Community".to_owned(), |c| c.name.clone()),
        Scope::Channel => chat.channel(&ChannelId::new(id)).map_or_else(
            || {
                chat.dms.iter().find(|d| d.id.0 == id).map_or_else(
                    || "Conversation".to_owned(),
                    crate::backend::DmChannel::title,
                )
            },
            |c| format!("#{}", c.name),
        ),
    }
}

fn choice_row<'a>(label: &'a str, on: bool, scope: Scope, id: &str, c: Choice) -> El<'a> {
    button(
        row![
            text(if on { "\u{2713}" } else { "" }).width(18),
            text(label).font(if on { BOLD } else { iced::Font::DEFAULT }),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([6, 10])
    .on_press(Msg::NotifChoose(scope, id.to_owned(), c))
    .style(theme::flat(on, 6.0))
    .into()
}

pub(crate) fn dialog<'a>(app: &'a App, chat: &'a Chat, scope: Scope, id: &str) -> El<'a> {
    let set: Setting = match scope {
        Scope::Community => chat.notif.community(id),
        Scope::Channel => chat.notif.channel(id),
    };
    let mut levels = Column::new().spacing(2);
    let channel = scope == Scope::Channel;
    let default = if channel {
        "Default (as the community)"
    } else {
        "Default (mentions only)"
    };
    for (label, level) in [
        ("All messages", Some(Level::All)),
        ("Mentions only", Some(Level::Mentions)),
        ("Nothing", Some(Level::None)),
        (default, None),
    ] {
        levels = levels.push(choice_row(
            label,
            set.level == level,
            scope,
            id,
            Choice::Level(level),
        ));
    }
    let mut mutes = Column::new().spacing(2);
    for (m, label) in MUTES {
        mutes = mutes.push(choice_row(label, false, scope, id, Choice::Mute(m)));
    }
    let mut body = column![
        text("Notifications").size(20).font(SERIF),
        muted(title(chat, scope, id)),
        text("Notify me for").font(BOLD),
        levels,
        text("Mute").font(BOLD),
    ]
    .spacing(8);
    if let Some(until) = set.muted_until.filter(|t| *t > app.now) {
        body = body.push(muted(mute_note(until, app.now)));
        body = body.push(choice_row("Unmute", false, scope, id, Choice::Unmute));
    }
    body = body.push(mutes).push(row![
        iced::widget::space::horizontal(),
        button(text("Close"))
            .padding([8, 14])
            .on_press(Msg::CloseDialog)
            .style(theme::secondary),
    ]);
    modal(body.into())
}
