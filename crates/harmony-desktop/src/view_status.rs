// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The "Set status" dialog. The form is in [`crate::status`]; opening and saving are in
//! `app/status.rs`.

use iced::widget::{Column, Row, button, column, container, row, space, text, text_input};
use iced::{Alignment, Length};

use crate::app::{App, Msg};
use crate::expressions::{Pick, search_emoji};
use crate::state::Chat;
use crate::status::{ActivityKind, Expiry, StatusEmoji, StatusForm, StatusMsg as S};
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, muted};
use crate::view_expressions::picture;

fn msg(m: S) -> Msg {
    Msg::Status(m)
}

/// Emoji shown in the chooser at most (the full list is long; typing narrows it).
pub(crate) const SHOWN: usize = 72;
const COLUMNS: usize = 9;

pub fn dialog<'a>(app: &'a App, chat: &'a Chat, f: &'a StatusForm) -> El<'a> {
    let accent = theme::accent(app.accent);
    let left = f.left();
    let face: El<'a> = match &f.emoji {
        Some(e @ StatusEmoji::Custom { .. }) => {
            let key = chat.status_emoji_ref(e).map(|r| r.key());
            picture(app, &key.unwrap_or_default(), &e.glyph(), 22.0)
        }
        e => text(
            e.as_ref()
                .map_or_else(|| "🙂".to_owned(), StatusEmoji::glyph),
        )
        .size(18)
        .font(crate::fonts::EMOJI)
        .into(),
    };
    let mut col = Column::new()
        .spacing(14)
        .push(text("Set status").size(20).font(SERIF))
        .push(
            row![
                button(face)
                    .padding([6, 12])
                    .on_press(msg(S::ToggleChooser))
                    .style(theme::flat(f.choosing, 8.0)),
                text_input("What's your status?", &f.text)
                    .id("status-text")
                    .on_input(|s| msg(S::Text(s)))
                    .on_submit(Msg::DialogSubmit)
                    .padding(10)
                    .style(theme::input(accent))
                    .width(Length::Fill),
                text(left.to_string()).size(12).color(if left < 0 {
                    theme::t().danger
                } else {
                    theme::t().text_faint
                }),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    if let Some(host) = f.emoji.as_ref().and_then(|e| chat.status_emoji_host(e)) {
        let only = format!("Shown as a picture only on {host}");
        col = col.push(text(only).size(12).color(theme::t().text_muted));
    }
    if f.emoji.is_some() {
        col = col.push(
            button(text("Remove the emoji").size(12))
                .padding([3, 8])
                .on_press(msg(S::ClearEmoji))
                .style(theme::flat(false, 6.0)),
        );
    }
    if f.choosing {
        col = col.push(chooser(app, chat, f));
    }
    // Clear after.
    let mut after = Row::new().spacing(6).align_y(Alignment::Center);
    for e in Expiry::ALL {
        after = after.push(
            button(text(e.label()).size(13))
                .padding([5, 10])
                .on_press(msg(S::Expiry(e)))
                .style(theme::flat(f.expiry == e, 8.0)),
        );
    }
    col = col.push(column![text("Clear after").size(14).font(BOLD), after.wrap()].spacing(6));
    // Activity.
    let mut kinds = Row::new().spacing(6).align_y(Alignment::Center).push(
        button(text("None").size(13))
            .padding([5, 10])
            .on_press(msg(S::Kind(None)))
            .style(theme::flat(f.kind.is_none(), 8.0)),
    );
    for k in ActivityKind::ALL {
        kinds = kinds.push(
            button(text(k.label()).size(13))
                .padding([5, 10])
                .on_press(msg(S::Kind(Some(k))))
                .style(theme::flat(f.kind == Some(k), 8.0)),
        );
    }
    let mut activity = column![text("Activity").size(14).font(BOLD), kinds.wrap()].spacing(6);
    if f.kind.is_some() {
        activity = activity.push(
            text_input("What are you doing?", &f.activity_text)
                .on_input(|s| msg(S::ActivityText(s)))
                .on_submit(Msg::DialogSubmit)
                .padding(10)
                .style(theme::input(accent)),
        );
    }
    col = col.push(activity);
    col = col.push(muted(
        "Your status and activity are not encrypted: the server and everyone who sees your presence can read them.",
    ).size(12));
    if let Some(e) = &f.error {
        col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
    }
    col = col.push(
        row![
            button(text("Clear status"))
                .padding([8, 14])
                .on_press_maybe((!f.busy).then_some(msg(S::Clear)))
                .style(theme::flat(false, 8.0)),
            space::horizontal(),
            button(text("Cancel"))
                .padding([8, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
            button(text(if f.busy { "Saving..." } else { "Save" }).font(SEMI))
                .padding([8, 18])
                .on_press_maybe((!f.busy && left >= 0).then_some(msg(S::Save)))
                .style(theme::primary(theme::t().accent)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );
    crate::view::modal_wide(col.into(), 560.0)
}

/// A search box and a grid of emoji (the community's own first).
fn chooser<'a>(app: &'a App, chat: &'a Chat, f: &'a StatusForm) -> El<'a> {
    let all = chat.all_emoji();
    let picks = search_emoji(&f.emoji_query, &all);
    let mut grid: Column<'a, Msg> = Column::new().spacing(2);
    let mut line: Row<'a, Msg> = Row::new().spacing(2);
    let mut n = 0;
    for p in picks.iter().take(SHOWN) {
        let (face, token): (El<'a>, String) = match p {
            Pick::Custom(c) | Pick::Foreign(c, _) => (
                picture(app, &c.id, &format!(":{}:", c.name), 24.0),
                c.token(),
            ),
            Pick::Unicode(g, _) => (
                text(*g).size(18).font(crate::fonts::EMOJI).into(),
                (*g).to_owned(),
            ),
        };
        line = line.push(
            button(face)
                .width(44)
                .height(34)
                .padding(2)
                .on_press(msg(S::PickEmoji(token)))
                .style(theme::flat(false, 6.0)),
        );
        n += 1;
        if n % COLUMNS == 0 {
            grid = grid.push(std::mem::replace(&mut line, Row::new().spacing(2)));
        }
    }
    if n % COLUMNS != 0 {
        grid = grid.push(line);
    }
    if picks.is_empty() {
        grid = grid.push(muted("No emoji match that."));
    }
    container(
        column![
            text_input("Search emoji", &f.emoji_query)
                .on_input(|s| msg(S::EmojiQuery(s)))
                .padding(8)
                .size(13)
                .style(theme::input(theme::accent(app.accent))),
            grid,
        ]
        .spacing(8),
    )
    .padding(8)
    .style(theme::chip)
    .into()
}
