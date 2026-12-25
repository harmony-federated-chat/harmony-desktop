// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Who can read this channel", opened from the lock in a channel's header.

use iced::widget::{Column, column, container, mouse_area, opaque, row, scrollable, text};
use iced::{Alignment, Length, Padding};

use crate::app::{App, Msg, ReadersMsg};
use crate::readers::{Open, People};
use crate::state::Chat;
use crate::theme::{self};
use crate::view::{BOLD, El, face_in, muted};

const WIDTH: f32 = 260.0;
const ROW: f32 = 32.0;
const MAX_LIST: f32 = 288.0;

/// The list, with its top left corner near the pointer (moved so it stays in the window). A
/// click outside closes it.
pub(crate) fn list<'a>(app: &'a App, chat: &'a Chat, open: &'a Open) -> El<'a> {
    let mut col = column![
        text("Who can read this channel")
            .size(12)
            .font(BOLD)
            .color(theme::t().text_faint)
    ]
    .spacing(6)
    .padding(10);
    let mut rows = 1.0;
    match &open.people {
        People::Asking => {}
        People::Unknown => col = col.push(muted("Not known yet.")),
        People::Known(people) => {
            let nav = chat.nav_of(&open.channel);
            let mut names = Column::new();
            for user in people {
                let name = chat.user_name_in(&nav, user);
                names = names.push(
                    row![
                        face_in(app, chat, &nav, user, &name, 24.0, None),
                        text(name).size(13)
                    ]
                    .spacing(8)
                    .height(ROW)
                    .align_y(Alignment::Center),
                );
                rows += 1.0;
            }
            col = col.push(container(scrollable(names)).max_height(MAX_LIST));
        }
    }
    let window = crate::pointer::window();
    let height = (rows * ROW).min(MAX_LIST) + 48.0;
    let left = open.at.x.min(window.width - WIDTH - 8.0).max(8.0);
    let top = (open.at.y + 16.0)
        .min(window.height - height - 8.0)
        .max(8.0);
    let card = container(col).width(WIDTH).style(theme::card);
    let close = Msg::Readers(ReadersMsg::Close);
    opaque(
        mouse_area(
            container(opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    left,
                    top,
                    ..Padding::ZERO
                }),
        )
        .on_press(close.clone())
        .on_right_press(close),
    )
}
