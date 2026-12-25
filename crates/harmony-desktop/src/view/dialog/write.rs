// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The "Write to somebody" dialog.

use iced::Length;
use iced::widget::{Column, button, column, row, scrollable, text, text_input};

use crate::app::{App, Msg, WriteMsg};
use crate::state::Chat;
use crate::theme::{self};
use crate::write::WriteForm;

use super::*;

pub(super) fn dialog<'a>(app: &'a App, chat: &'a Chat, f: &'a WriteForm) -> El<'a> {
    let accent = theme::accent(app.accent);
    let typed = chat.typed_target(&f.query);
    let count = crate::write::targets(&f.chosen, typed.as_ref()).len();
    let mut col = column![text("Write to somebody").size(20).font(SERIF)].spacing(10);
    if !f.chosen.is_empty() {
        let chips = f.chosen.iter().map(|u| {
            button(
                iced::widget::row![
                    text(chat.account_name(u)).size(13),
                    crate::icons::icon(crate::icons::CLOSE, 12.0, theme::t().text_muted),
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            )
                .padding([4, 10])
                .on_press(WriteMsg::Remove(u.clone()).into())
                .style(theme::secondary)
                .into()
        });
        col = col.push(row(chips).spacing(6).wrap());
    }
    let mut another = button(text("Add another").size(13))
        .padding([10, 12])
        .style(theme::secondary);
    if typed.is_some() {
        another = another.on_press(WriteMsg::AddTyped.into());
    }
    col = col.push(section_title("Address")).push(
        row![
            text_input("name@server", &f.query)
                .id("dialog-input")
                .on_input(|v| WriteMsg::Query(v).into())
                .on_submit(Msg::Write(WriteMsg::Submit))
                .padding(10)
                .style(theme::input(accent)),
            another,
        ]
        .spacing(8),
    );
    let found = chat.write_suggestions(&f.chosen, &f.query);
    if !found.is_empty() {
        let mut list = Column::new().spacing(2);
        for u in found {
            list = list.push(
                button(row![
                    text(u.name).size(14).width(Length::Fill),
                    text(u.handle).size(12).color(theme::t().text_faint),
                ])
                .width(Length::Fill)
                .padding([6, 10])
                .on_press(WriteMsg::Choose(u.id).into())
                .style(theme::flat(false, 6.0)),
            );
        }
        col = col
            .push(section_title("People you know"))
            .push(scrollable(list));
    }
    if count > 1 {
        col = col.push(
            text_input("Group name (optional)", &f.name)
                .on_input(|v| WriteMsg::Name(v).into())
                .on_submit(Msg::Write(WriteMsg::Submit))
                .padding(10)
                .style(theme::input(accent)),
        );
    }
    let busy = f.checking.is_some() || f.starting.is_some();
    if busy {
        let doing = if f.starting.is_some() {
            "Starting the conversation…".to_owned()
        } else {
            format!("Looking up {}…", f.looking)
        };
        col = col.push(text(doing).size(13).color(theme::t().text_faint));
    }
    if let Some(e) = &f.error {
        col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
    }
    let label = if count > 1 { "Start group" } else { "Write" };
    let mut ok = button(text(label))
        .padding([8, 18])
        .style(theme::primary(accent));
    if !busy {
        ok = ok.on_press(Msg::Write(WriteMsg::Submit));
    }
    modal(
        col.push(
            row![
                iced::widget::space::horizontal(),
                button(text("Cancel"))
                    .padding([8, 14])
                    .on_press(Msg::CloseDialog)
                    .style(theme::flat(false, 8.0)),
                ok,
            ]
            .spacing(8),
        )
        .into(),
    )
}
