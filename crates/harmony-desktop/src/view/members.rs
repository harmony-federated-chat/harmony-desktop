// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The member list.

use iced::widget::{Column, button, column, container, mouse_area, row, scrollable, text};
use iced::{Alignment, Color, Length, Padding};

use crate::app::{App, Msg};
use crate::backend::{CommunityId, Presence, UserId};
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(crate) fn members<'a>(app: &'a App, chat: &'a Chat, g: &'a CommunityId) -> El<'a> {
    let mut col = Column::new().spacing(2);
    for group in chat.member_groups(g) {
        col = col.push(
            container(
                text(format!(
                    "{} {}",
                    group.title.to_uppercase(),
                    group.members.len()
                ))
                .size(11)
                .font(BOLD)
                .color(theme::t().text_faint),
            )
            .padding(Padding {
                top: 10.0,
                bottom: 4.0,
                left: 8.0,
                right: 0.0,
            }),
        );
        for u in &group.members {
            col = col.push(member_row(app, chat, Some(g), u));
        }
    }
    scrollable(col).height(Length::Fill).into()
}

/// The members of a group conversation: it has no roles, and nothing to do to them.
pub(crate) fn group_members<'a>(
    app: &'a App,
    chat: &'a Chat,
    dm: &'a crate::backend::DmChannel,
) -> El<'a> {
    let mut col = Column::new().spacing(2);
    for u in std::iter::once(&chat.me.id).chain(dm.participants.iter().map(|u| &u.id)) {
        col = col.push(member_row(app, chat, None, u));
    }
    scrollable(col).height(Length::Fill).into()
}

/// A member, in the community `g` (`None`: a group conversation).
pub(super) fn member_row<'a>(
    app: &'a App,
    chat: &'a Chat,
    g: Option<&CommunityId>,
    u: &UserId,
) -> El<'a> {
    let name = chat.user_name(u);
    let p = chat.presence_of(u);
    let color = g
        .and_then(|g| chat.role_color(g, u))
        .map_or(theme::t().text, |[r, g, b]| {
            theme::readable(Color::from_rgb8(r, g, b), theme::t().bg_sidebar)
        });
    let color = if p == Presence::Offline {
        color.scale_alpha(0.5)
    } else {
        color
    };
    let user = chat.user(u);
    let status = user.as_ref().and_then(|x| x.status.parts(app.now));
    let mut line = row![text(name.clone()).size(14).color(color)]
        .spacing(6)
        .align_y(Alignment::Center);
    if chat.user(u).is_some_and(|x| x.bot) {
        line = line.push(crate::view_profile::chip("BOT", theme::accent(app.accent)));
    }
    let mut label = column![line];
    if let Some((emoji, s)) = status {
        let faint = theme::t().text_faint;
        label = label.push(super::status_line(app, chat, emoji, &s, 11.0, faint, color));
    }
    let row = button(
        row![face(app, chat, u, &name, 32.0, Some(p)), label]
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([4, 8])
    .on_press(Msg::OpenProfile(u.clone()))
    .style(theme::flat(false, 6.0));
    let mut row = mouse_area(row);
    if g.is_some() {
        row = row.on_right_press(Msg::UserMenu(crate::usermenu::UserMenuMsg::Open(u.clone())));
    }
    row.into()
}
